#![forbid(unsafe_code)]
//! High-fidelity filesystem invalidation, independent of the platform backend.
//!
//! [`watch`] subscribes to a vault tree and its schema source. Backend events are
//! deliberately erased into order-independent [`Batch`] values: paths say only
//! what may have changed, and a [`RescanScope`] says notification loss made that
//! path set incomplete. The bias is one-way: redundant invalidation is cheap;
//! an omitted change can support a wrong answer.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::os::fd::AsFd as _;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use notify::event::{CreateKind, EventKind, ModifyKind, RenameMode};
use notify::{Config, Event, PollWatcher, RecursiveMode};

use crate::exclusion::Exclusions;
use crate::hash::uncounted_echo_hashed_from;
use crate::path::{CaseSensitivity, NormalizedPath, PathError, PathNormalizer};
use crate::write::{Act, AfterState};
use crate::{Identity, PostState, path_identity};

mod build_authority;
mod faults;
use build_authority::BuildProof;
pub use build_authority::{
    BUILD_FACT_CAP, BuildAuthority, BuildObserver, BuildWithdrawal, TakenRoots,
};

use faults::{Boundary, HealWindow, WatchFaults};

/// Wait for fixture writes made before this call to pass through FSEvents.
///
/// `dir` must be the scratch directory outside the vault root, after its last
/// pre-attach write. FSEvents numbers changes asynchronously, so its history
/// marker alone cannot exclude those writes from a later attachment. Delivery
/// is ordered: observing a sentinel written after the fixture puts its earlier
/// writes behind the next stream's current-event-ID reading. The sentinel is
/// outside the vault so its creation and cleanup cannot invalidate that
/// attachment's build authority. Linux needs no such barrier.
///
/// Available only with `induced-failure`. A failed stream, an expired delivery
/// wait or failed sentinel I/O returns an error rather than assuming settlement.
#[cfg(feature = "induced-failure")]
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Test-support sentinel in the caller's scratch directory.
pub fn settle_prior_changes(dir: &Path, budget: Duration) -> Result<(), WatchError> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (dir, budget);
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        use notify::Watcher;
        use std::sync::atomic::{AtomicU64, Ordering};

        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let io_error = |error: std::io::Error| WatchError::Backend(error.to_string());
        let dir = std::fs::canonicalize(dir).map_err(io_error)?;
        let sentinel = dir.join(format!(
            ".norn-prior-changes-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        let expected = sentinel.clone();
        let (delivered, delivery) = mpsc::channel();
        let mut watcher = notify::fsevent::FsEventWatcher::with_event_history(
            move |event: notify::Result<Event>| {
                let answer = match event {
                    Err(error) => Err(backend(error)),
                    Ok(event) if event.need_rescan() => Err(WatchError::Backend(
                        "FSEvents lost events while settling fixture writes".into(),
                    )),
                    Ok(event) if event.paths.contains(&expected) => Ok(()),
                    Ok(_) => return,
                };
                let _ = delivered.send(answer);
            },
            history_boundary(notify::fsevent::current_event_id())?,
            || {},
        )
        .map_err(backend)?;
        watcher
            .watch(&dir, RecursiveMode::Recursive)
            .map_err(backend)?;
        std::fs::File::create_new(&sentinel).map_err(io_error)?;
        let answer = delivery
            .recv_timeout(budget)
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => WatchError::SynchronizationExpired,
                mpsc::RecvTimeoutError::Disconnected => {
                    WatchError::Backend("fixture settlement stream ended".into())
                }
            })
            .and_then(|answer| answer);
        drop(watcher);
        let cleanup = std::fs::remove_file(&sentinel).map_err(io_error);
        answer.and(cleanup)
    }
}

/// A trailing quiet period that closes a naturally settled batch.
pub const QUIET_WINDOW: Duration = Duration::from_millis(50);
/// The longest a continuous event stream may postpone delivery.
pub const MAX_BATCH_AGE: Duration = Duration::from_millis(500);
/// How long an own-write outcome remains eligible for suppression, matched
/// or not: FSEvents can report one write more than once.
pub const OWN_WRITE_TTL: Duration = Duration::from_secs(5);
/// The authored bound on distinct dirty roots retained before widening to a rescan.
///
/// 8,192 holds one complete 7,320-file soak-profile burst (6,000 documents plus
/// its generated clutter) with headroom, while still bounding an adversarial burst.
pub const DIRTY_ROOT_CAP: usize = 8192;
/// The authored bound on pending own-write outcomes. Overflow fails open.
///
/// 4,096 holds two complete 2,000-document realistic-profile rewrites during
/// the ledger's short lifetime. An outcome stands for [`OWN_WRITE_TTL`] whether
/// or not a report matched it, and a move records two, so the budget counts
/// acts within one lifetime; reaching the cap prunes expired outcomes first.
pub const OWN_WRITE_CAP: usize = 4096;

/// The control-plane state of one watcher subscription.
///
/// This state is deliberately separate from [`Batch`]: readiness is proof
/// about coverage, not a filesystem fact to reconcile.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SubscriptionState {
    /// Coverage edges are still establishing their backend boundary.
    Synchronizing,
    /// Every planned edge has crossed its backend boundary.
    Live,
    /// Coverage establishment or established coverage failed permanently.
    Terminal(WatchError),
}

/// A coverage partition whose exact changed paths are no longer known.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum RescanScope {
    /// The recursively watched vault tree.
    Vault,
    /// The configured schema source.
    Schema,
}

/// What a report says about the path it spells.
///
/// On a folding volume one identity has several spellings, and the batch keeps
/// one of them for a consumer to derive at. This is the standing that decides
/// which: only a name the tree still renders is worth deriving at.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Spelling {
    /// The path stands, so the directory renders this spelling.
    Rendered,
    /// The path is gone — removed, or the name a rename moved away from — so
    /// the directory renders this spelling no longer.
    Retired,
}

/// One settled, backend-independent set of filesystem facts.
///
/// Equality compares every field, but reads each at its own identity:
/// `NormalizedPath` compares by fold key, so two batches carrying different
/// spellings of one identity are equal — the retained spelling is a
/// derivation input, not an equality fact. `retired` is compared in full:
/// what a root speaks for turns on whether the name it carries was reported
/// gone, so equality that read past it would call two batches the same when
/// folding a third into each settles a different set.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct Batch {
    vault_roots: BTreeSet<NormalizedPath>,
    /// Those of `vault_roots` carried at a name a report said is gone.
    ///
    /// [`Batch::close`] reads it, which is the whole of why it is kept: a root
    /// nothing has spelled live answers for its range the way a removal does,
    /// and that covers a root whose own report also said the path is gone. It
    /// does not cover one that says a path *stands* — such a report is later
    /// evidence that something under the retired name is there, and the name
    /// the covering root carries is the one that died.
    ///
    /// It crosses a fold, because the fold is where coverage is decided again,
    /// and it is part of a batch's identity for the same reason: two batches
    /// carrying one set of roots at one standing apiece fold the same way, and
    /// two carrying the same roots at different standings do not.
    ///
    /// It holds only names `vault_roots` also holds. Every leg that drops a
    /// root drops the death recorded against it in the same step, so no
    /// standing outlives the root it is about.
    retired: BTreeSet<NormalizedPath>,
    schema_dirty: bool,
    rescans: BTreeSet<RescanScope>,
}

impl Batch {
    /// One widened invalidation, useful when a host learns uncertainty outside
    /// the platform backend itself.
    pub fn rescan(scope: RescanScope) -> Self {
        Self {
            rescans: BTreeSet::from([scope]),
            ..Self::default()
        }
    }
    /// One settled schema invalidation and no vault path.
    ///
    /// This is the fact an edit to the configured schema source carries,
    /// separated from whatever else the events reporting it touched: a batch
    /// the coalescer settles for an in-vault schema also names that schema's
    /// own path among its dirty roots, and one settled for an external source
    /// names nothing inside the vault at all.
    ///
    /// The batch's fields are private, so this constructor is the one way a
    /// consumer outside this crate stands the fact up without a coalescer;
    /// the host's schema-reconcile tests are its present callers.
    pub fn schema_change() -> Self {
        Self {
            schema_dirty: true,
            ..Self::default()
        }
    }
    /// One settled invalidation of a vault path, and no other fact.
    ///
    /// The root stands for its own entry and every descendant of it, which is
    /// the shape a coalesced backend event settles into. The batch's fields
    /// are private, so this constructor is the one way a consumer outside this
    /// crate stands a per-path invalidation up without a coalescer: the host's
    /// absorbing-wait cases, which drive a pump with the reports they name
    /// rather than the ones a platform happens to deliver, are callers, and
    /// so is `norn-host`'s apply job, handing its entry the paths a changeset
    /// that did not commit leaves to heal.
    pub fn vault_change(root: NormalizedPath) -> Self {
        Self {
            vault_roots: BTreeSet::from([root]),
            ..Self::default()
        }
    }
    /// The same invalidation, carrying that the reported path is gone.
    ///
    /// The two constructors are the two standings a report can have, and the
    /// difference is not decoration: a root nothing has spelled live never
    /// displaces a live spelling of its identity, and it covers only a root
    /// that also died. A caller standing an invalidation up without a coalescer
    /// therefore has to say which it is, or a removal it means to state would
    /// speak for the live names under it.
    ///
    /// The batch's fields are private, so this is the one way that standing is
    /// spelled from outside the crate; the host's fold cases, which stand a
    /// delivery up from the reports they name rather than the ones a platform
    /// happens to produce, are callers too. So is `norn-host`'s apply job,
    /// whose changeset did not commit: an apply that vacates a path knows the
    /// path is gone before any backend reports it, and the heal it hands its
    /// entry has to say so or the root it names would speak for whatever the
    /// same window left standing beneath it.
    pub fn vault_removal(root: NormalizedPath) -> Self {
        Self {
            retired: BTreeSet::from([root.clone()]),
            vault_roots: BTreeSet::from([root]),
            ..Self::default()
        }
    }
    /// Normalized vault-relative roots whose entries and descendants are invalid.
    ///
    /// A root stands at one identity, and on a folding volume several spellings
    /// share one. The spelling a root carries is the last one reported for that
    /// identity by a report naming a path that stands — so a rename that only
    /// flips case leaves the root spelled the way the directory now renders it,
    /// and the disappearance of the pre-rename spelling does not put it back.
    ///
    /// The spelling is a root's own, and a root does not re-spell the ancestors
    /// of another. **No root has to, because no root stands beneath another.**
    /// A root covers its own entry and everything under it, so a root that
    /// another already covers is a second name for work the first one carries —
    /// and the set drops it rather than keeping a path spelled through an
    /// ancestor whose own report is the later evidence about that ancestor's
    /// name. A directory case rename reports the directory and not its
    /// descendants, so a descendant that is separately dirty in the same batch
    /// arrives spelled through the name the directory rendered *before* the
    /// rename; the covering root is what the consumer derives at, and it
    /// carries the name the directory renders now.
    ///
    /// **That name is as good as the reports behind it.** Where a backend
    /// reports the half a rename moved away from as a path that stands, and
    /// reports it last, the covering root carries a spelling the tree no longer
    /// renders. Nothing here tells that apart from the same rename the other
    /// way round: both are two roots disagreeing about a shared ancestor's
    /// spelling, with no report saying which name a directory entry holds.
    /// What resolves it is a reading of the tree, and this is a reading of
    /// reports: [`crate::Vault::reach`] is that reading, and it answers a root
    /// at the spelling each directory lists, so a consumer deriving through it
    /// lands the rendered spelling whichever one the root carries. Neither
    /// backend this crate ships produces the shape: a native stream reports
    /// the halves in the order they happened, so the name the tree renders
    /// lands last, and the poll backend reports the old spelling as a death,
    /// which never displaces a live name. Reaching it takes a backend that
    /// reports the dead half last as a path that stands, or a consumer folding
    /// [`Batch::vault_change`] at the dead spelling after the live one.
    ///
    /// **A root nothing has spelled live covers only what also died.** Every
    /// covering root answers for its whole range — one reading enumerates the
    /// subtree, the other says there is nothing in it — but only a name a
    /// report said stands is worth deriving at, which is the same standing the
    /// spelling rule above turns on. So a root reported gone subsumes a
    /// descendant reported gone, and a descendant reported to stand is kept
    /// beside it: that report is later evidence that something under the
    /// retired name is there, and dropping it would leave the identity
    /// reachable only through the name that died.
    ///
    /// **A covering root also answers for names no walk of this vault enters.**
    /// A consumer derives at a root by walking it, and a walk refuses some
    /// names outright — a shadow name, a symbolic link, an entry that is
    /// neither file nor directory — so a covered root spelled *through* one of
    /// those names addresses a place a walk reads nothing at. The covering
    /// root's answer there is that nothing is under the refused name, which is
    /// the answer a build from zero gives, so such a root is subsumed like any
    /// other and no fact is lost with it. Exclusions do not widen the gap:
    /// membership is closed downwards, so an exclusion refusing a covering root
    /// refuses everything beneath it, and one refusing only a covered root
    /// leaves that root nothing to address either way.
    ///
    /// **The set is the same whatever order the reports arrived in.** Coverage
    /// is decided over the whole batch once no further report belongs to it and
    /// nothing further will be taken out of it, because what a root speaks for
    /// turns on whether its own name was reported gone — that can be the last
    /// thing a window carries — and because a drop cannot be taken back, so a
    /// root removed after coverage was read would take live descendants with
    /// it. Own-write suppression is such a removal, and it runs first.
    pub fn vault_roots(&self) -> &BTreeSet<NormalizedPath> {
        &self.vault_roots
    }
    /// Whether the configured schema source may have changed.
    pub fn schema_dirty(&self) -> bool {
        self.schema_dirty
    }
    /// Coverage partitions whose precise dirty set was lost.
    pub fn rescans(&self) -> &BTreeSet<RescanScope> {
        &self.rescans
    }

    /// Keep only vault roots accepted by `keep`, with their standing intact.
    pub fn retain_vault_roots(&mut self, mut keep: impl FnMut(&NormalizedPath) -> bool) {
        self.vault_roots.retain(|root| keep(root));
        self.retired.retain(|root| self.vault_roots.contains(root));
    }

    /// Remove all facts from the separately watched schema source.
    pub fn discard_schema_facts(&mut self) {
        self.schema_dirty = false;
        self.rescans.remove(&RescanScope::Schema);
    }

    /// Record one dirty root at the spelling the reporting event carried.
    ///
    /// A [`NormalizedPath`] compares on its fold identity alone, so a plain set
    /// insert of a fold-equal root is a no-op and the set keeps whichever
    /// spelling arrived first. A rename that only flips case reports one
    /// identity at two spellings, and a consumer deriving from the wrong one
    /// carries a name no directory entry holds — so which of the two the set
    /// keeps is the spelling the *tree* renders, not the one that arrived last.
    ///
    /// [`Spelling::Rendered`] displaces whatever stood before it, because a
    /// report of a path that stands is later evidence about a live name.
    /// [`Spelling::Retired`] only fills an identity nothing has spelled yet: a
    /// report that a path is gone says which name died, never which one lives.
    /// Backends split a case flip both ways round — a native stream reports the
    /// two spellings in the order the renames happened, and the poll backend
    /// diffs its own scan and so reports the new spelling's arrival before the
    /// old one's disappearance — and this rule reads both to the live name.
    ///
    /// The identity is recorded exactly once either way: a re-spelling is not a
    /// second place to walk.
    ///
    /// **Coverage is no part of this.** Whether a root is one another speaks
    /// for is [`Batch::close`]'s answer, taken over the whole batch once no
    /// further report belongs to it. What this records for it is the standing
    /// the answer turns on: whether the name the set ends up carrying for an
    /// identity is one a report said is gone.
    fn note_vault_root(&mut self, root: NormalizedPath, spelling: Spelling) {
        match spelling {
            // A live name the set is not already carrying as a dead one is a
            // second name for the identity, and taking it is what withdraws
            // the death recorded against the first. A live report *of the dead
            // name itself* withdraws nothing: something said that name is gone,
            // and a batch that let it speak for the live paths under it would
            // be reading one of two reports about it.
            Spelling::Rendered => {
                if !self.carries_the_dead_name(&root) {
                    self.retired.remove(&root);
                }
                self.vault_roots.replace(root);
            }
            // A death is news about the name it spells: where the set carries
            // that very name, or carries nothing for the identity yet, what it
            // will carry is a dead name.
            Spelling::Retired => {
                if self.carries_the_dead_name(&root) || !self.vault_roots.contains(&root) {
                    self.retired.insert(root.clone());
                }
                self.vault_roots.insert(root);
            }
        }
    }

    /// Whether the set carries this identity at the very name a death spells.
    ///
    /// Where the set carries another name for the identity, that name is the
    /// one a rename moved *to* and this report is the half that moved away
    /// from — which is the order the poll backend reports a case flip in — so
    /// the spelling rule keeps the live name and the live name goes on speaking
    /// for everything under it.
    fn carries_the_dead_name(&self, root: &NormalizedPath) -> bool {
        self.vault_roots
            .get(root)
            .is_some_and(|standing| standing.as_path() == root.as_path())
    }

    /// Decide coverage over the whole batch, which is what closes it.
    ///
    /// A root covers its own entry and everything under it, so a root another
    /// one speaks for is a second name for work the first already carries and
    /// the batch drops it. **Deciding it here rather than as each report lands
    /// is what makes the answer the batch's own.** A root can be reported live
    /// and then reported gone inside one window, and what a root speaks for
    /// turns on which of those it ends at — so a decision taken at arrival
    /// would be a decision taken on half the reports, and the two halves of a
    /// rename would settle differently depending on which reached the watcher
    /// first. For the same reason it is read after own-write suppression rather
    /// than before it: suppression takes roots out, and a cover taken out after
    /// it had swallowed a descendant would carry that descendant's fact away
    /// with it, though nothing about the descendant was ever own-written.
    ///
    /// The order is the comparison key with a separator carried on it, because
    /// the key alone does not put a root's descendants directly after it: a
    /// sibling whose next byte sorts below the separator lands between the two.
    /// Under the carried separator they nest, so one stack of covering roots
    /// reads the whole set in a single pass.
    fn close(&mut self) {
        if self.vault_roots.len() < 2 {
            return;
        }
        let mut ordered: Vec<(Vec<u8>, NormalizedPath)> = std::mem::take(&mut self.vault_roots)
            .into_iter()
            .map(|root| {
                let mut key = root.comparison_key().as_bytes().to_vec();
                key.push(b'/');
                (key, root)
            })
            .collect();
        ordered.sort_by(|left, right| left.0.cmp(&right.0));

        let mut covers: Vec<NormalizedPath> = Vec::new();
        for (_, root) in ordered {
            while covers.last().is_some_and(|cover| !root.starts_with(cover)) {
                covers.pop();
            }
            // A root nothing has spelled live speaks only for what also died. A
            // report that a path under it stands is later evidence about the
            // live name, and it is the only root that would name the identity
            // at a name the tree renders.
            let spoken_for = covers
                .last()
                .is_some_and(|cover| !self.retired.contains(cover) || self.retired.contains(&root));
            if spoken_for {
                self.retired.remove(&root);
                continue;
            }
            self.vault_roots.insert(root.clone());
            covers.push(root);
        }
    }

    /// Forget every dirty root, which is what a widening to a rescan leaves.
    fn clear_vault_roots(&mut self) {
        self.vault_roots.clear();
        self.retired.clear();
    }

    /// Merge another settled batch without losing any uncertainty.
    ///
    /// Where the two name one identity, `other`'s spelling wins: a caller folds
    /// batches in the order the vault produced them, so `other` carries the
    /// later evidence.
    ///
    /// **A root the other batch never saw stand crosses the fold as one.**
    /// Whether a name died is what coverage reads, and a fold that called every
    /// root live would have a batch's own dead spelling subsume a live
    /// descendant beside it — so the fold asks each root what it is rather than
    /// declaring the lot of them rendered. That is the same rule the reports
    /// behind a batch are read by: a retired root fills an identity nothing has
    /// spelled live and displaces nothing.
    pub fn merge(&mut self, other: Batch) {
        for root in other.vault_roots {
            let spelling = if other.retired.contains(&root) {
                Spelling::Retired
            } else {
                Spelling::Rendered
            };
            self.note_vault_root(root, spelling);
        }
        self.close();
        self.schema_dirty |= other.schema_dirty;
        self.rescans.extend(other.rescans);
        if self.vault_roots.len() > DIRTY_ROOT_CAP {
            self.clear_vault_roots();
            self.rescans.insert(RescanScope::Vault);
        }
    }

    /// Whether this envelope carries no invalidation fact.
    pub fn is_empty(&self) -> bool {
        self.vault_roots.is_empty() && !self.schema_dirty && self.rescans.is_empty()
    }
}

/// A terminal failure of watcher setup or established coverage.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WatchError {
    /// Coverage could not be installed or the backend later failed.
    Backend(String),
    /// The vault root itself disappeared or ceased to be covered.
    CoverageLost(PathBuf),
    /// Coverage did not become live before the caller's authored deadline.
    SynchronizationExpired,
}

impl fmt::Display for WatchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Backend(message) => write!(formatter, "filesystem watcher failed: {message}"),
            Self::CoverageLost(path) => {
                write!(formatter, "watch coverage was lost for {}", path.display())
            }
            Self::SynchronizationExpired => {
                write!(formatter, "filesystem watcher synchronization expired")
            }
        }
    }
}
impl std::error::Error for WatchError {}

/// Confirmed coverage loss explains an earlier backend symptom; every other
/// terminal cause keeps its precedence.
fn preferred_terminal(existing: Option<&WatchError>, detected: WatchError) -> WatchError {
    match existing {
        None => detected,
        Some(WatchError::Backend(_)) if matches!(detected, WatchError::CoverageLost(_)) => detected,
        Some(error) => error.clone(),
    }
}

/// The single-consumer source of settled batches returned by [`watch`].
///
/// Delivery is pull-only. [`Subscription::try_recv`] takes at most one settled
/// batch and returns at once, so a consumer reads on a tick of its own. That is
/// what the host needs: one thread scans every attachment in turn, and a
/// receive that parked it would spend the whole scan on whichever vault is
/// quietest.
///
/// A delivered batch is closed, and the delivery slot holds one. A consumer
/// that polls slowly therefore holds the coalescer behind the next batch it
/// closes, and everything arriving meanwhile merges into the batch still
/// pending behind that one — so slow polling widens the batches yet to come
/// rather than dropping facts, and a dirty set past [`DIRTY_ROOT_CAP`] widens
/// to a [`RescanScope::Vault`] rescan instead of growing. More than one batch
/// can be waiting, so a consumer that wants everything settled receives until
/// `try_recv` reports no batch.
///
/// **No batch enters the delivery slot while a heal window is open.** A batch
/// the coalescer closed before [`Subscription::begin_heal`] and had not placed
/// is held for the window instead, and [`Subscription::finish_heal`] returns
/// it ahead of the window's own accumulation. The batches the slot holds when
/// a window closes are therefore the ones it held when the window opened, less
/// what the consumer took, and every batch after them is newer than the heal's.
///
/// A terminal [`WatchError`] is the last fact a subscription carries: it is
/// delivered once, no batch follows it, and a receive after it reports either
/// no batch or that the watcher stopped.
///
/// Synchronization and heal handoff also read the registered root identity. A
/// changed identity ends coverage with [`WatchError::CoverageLost`], superseding
/// a backend error that may be its symptom. Receiving a backend error checks
/// the anchor too. The backend also watches the registered name, so a later
/// retarget ends the stream without adding filesystem reads to quiet receives.
///
/// It is not cloneable — one subscription, one consumer — and dropping it tears
/// the backend down and joins the worker.
pub struct Subscription {
    batches: Option<mpsc::Receiver<Result<Batch, WatchError>>>,
    watcher: Option<Box<dyn notify::Watcher + Send>>,
    worker: Option<thread::JoinHandle<()>>,
    control: Arc<(Mutex<SubscriptionState>, Condvar)>,
    state: Arc<Mutex<State>>,
    /// Signalled under the state lock whenever a closed batch can move: the
    /// coalescer hands one over, a receive makes room in the delivery slot or
    /// takes the batch waiting unplaced, a closing heal window takes that
    /// batch, or the subscription is dropped.
    handoff: Arc<Condvar>,
    wake: Option<mpsc::SyncSender<()>>,
    faults: WatchFaults,
    /// Closed by the first [`Subscription::finish_heal`], and read by the fault
    /// seam's stream arm: the first delivery a consumer sees as a live change
    /// is the first one after a heal has taken up the coverage.
    first_heal: HealWindow,
    root_anchor: RootAnchor,
    /// The case behaviour detected for the covered root when this coverage was
    /// installed: the same detection every path this subscription reports is
    /// normalized under.
    sensitivity: CaseSensitivity,
}

/// The registered root name and the directory coverage was installed over.
///
/// Watch backends cover the canonical directory. Callers keep using the
/// registered path. The identity joins those names. Each subscription boundary
/// detects a retarget that the canonical watch cannot observe.
#[derive(Clone)]
struct RootAnchor {
    registered: PathBuf,
    covered: PathBuf,
    identity: Identity,
}

/// Private-lab eligibility since coverage began, without draining watcher facts.
/// This proves only the absence of accepted relevant observations, under the
/// ordinary backend fidelity limits; it proves neither filesystem atomicity nor
/// the absence of OS events the watcher has not yet seen.
#[cfg(any(test, feature = "induced-failure"))]
#[derive(Clone)]
pub struct Observation {
    state: Weak<Mutex<State>>,
    control: Weak<(Mutex<SubscriptionState>, Condvar)>,
    root: RootAnchor,
    invalid: Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(any(test, feature = "induced-failure"))]
impl Observation {
    /// Withdraw this attempt's shared authority after a source contradiction,
    /// even when no backend event reported it. Clones cannot restore eligibility.
    pub fn invalidate(&self) {
        self.invalid
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// A failed observation is permanently invalid, even if its root returns.
    pub fn is_current(&self) -> bool {
        use std::sync::atomic::Ordering;
        if self.invalid.load(Ordering::SeqCst) {
            return false;
        }
        let current = || {
            // Filesystem checks and reader acquisition hold no watcher lock.
            let state = self.state.upgrade()?;
            let control = self.control.upgrade()?;
            if let Err(error) = self.root.check() {
                // Anchor loss belongs to the subscription, not just this token:
                // restoration cannot mint fresh eligibility or resume coverage.
                record_terminal(&state, &control, error);
                return None;
            }
            let state = state.lock().ok()?;
            let live = matches!(*control.0.lock().ok()?, SubscriptionState::Live);
            Some(
                live && state.observation_revision == Some(0)
                    && state.terminal.is_none()
                    && !state.unsubscribed
                    && !state.coalescer_died,
            )
        };
        if current() != Some(true) {
            self.invalid.store(true, Ordering::SeqCst);
            return false;
        }
        true
    }
}

impl RootAnchor {
    fn check(&self) -> Result<(), WatchError> {
        match path_identity(&self.registered) {
            Ok(Some(identity)) if identity == self.identity => Ok(()),
            Ok(_) => Err(WatchError::CoverageLost(self.covered.clone())),
            Err(refusal) => Err(WatchError::Backend(refusal.to_string())),
        }
    }
}

impl Subscription {
    /// Mint only before any relevant fact has been accepted on this coverage.
    #[cfg(any(test, feature = "induced-failure"))]
    pub fn unchanged_observation(&self) -> Option<Observation> {
        let observation = Observation {
            state: Arc::downgrade(&self.state),
            control: Arc::downgrade(&self.control),
            root: self.root_anchor.clone(),
            invalid: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        observation.is_current().then_some(observation)
    }

    /// Reject a token minted by any other subscription, including the same root.
    #[cfg(any(test, feature = "induced-failure"))]
    pub fn accepts_observation(&self, observation: &Observation) -> bool {
        observation.state.ptr_eq(&Arc::downgrade(&self.state)) && observation.is_current()
    }

    /// The canonical directory this subscription covers.
    pub fn covered_root(&self) -> &Path {
        &self.root_anchor.covered
    }

    /// The identity of the root this coverage was installed over, which its
    /// anchor checks the registered path against on every poll.
    pub fn root_identity(&self) -> Identity {
        self.root_anchor.identity
    }

    /// The case behaviour this coverage proved for its root when it was
    /// installed, which is the behaviour every path it reports is normalized
    /// under. A consumer retains it rather than detecting it again.
    pub fn case_sensitivity(&self) -> CaseSensitivity {
        self.sensitivity
    }

    /// Wait until every coverage edge is live, or until coverage fails.
    ///
    /// Expiry is returned as a typed terminal watcher error. It does not
    /// synthesize a filesystem rescan or alter the backend selection.
    ///
    /// A failure here is the whole subscription's terminal fact, not just this
    /// caller's: it is recorded so the batch stream and [`Self::finish_heal`]
    /// refuse too. Coverage that could not prove itself never yields batches a
    /// consumer may treat as a complete account of the tree, whether or not
    /// that consumer read the error returned here.
    pub fn synchronize(&self, deadline: Duration) -> Result<(), WatchError> {
        // An armed barrier withheld the publication this wait is for, so it
        // ends the wait at once instead of holding the caller's authored
        // deadline against a boundary that is not coming. Everything below is
        // reached the way an expiry on a real machine reaches it.
        let outcome =
            wait_for_synchronization(&self.control, self.faults.synchronization_wait(deadline));
        if let Err(error) = &outcome {
            let mut state = self.state.lock().expect("watch state poisoned");
            state.build_authority.invalidate();
            state.terminal.get_or_insert_with(|| error.clone());
            drop(state);
            // The coalescer is parked with nothing pending, so the recorded
            // failure reaches the stream on this wake rather than behind
            // whatever the backend reports next.
            let _ = self
                .wake
                .as_ref()
                .expect("subscription wake sender present")
                .try_send(());
        }
        if matches!(outcome, Err(WatchError::Backend(_))) {
            self.check_root_anchor()?;
        }
        outcome?;
        self.check_root_anchor()
    }

    /// Hold settled output while a hash-authoritative heal is in flight.
    pub fn begin_heal(&self) {
        self.state.lock().expect("watch state poisoned").healing = true;
    }

    /// Close the heal window and take every fact accumulated during it, behind
    /// any batch the coalescer closed before the window opened and did not
    /// place in the delivery slot.
    ///
    /// Everything the backend reported across the window is handed back here,
    /// so the first delivery this consumer meets as a change of its own is the
    /// next one. That is what the fault seam's stream stage stands in place of,
    /// and closing the first window is what makes its arm eligible.
    ///
    /// Called with no window open, it takes the accumulation and nothing the
    /// slot is owed: a batch waiting for room in the slot stays there.
    ///
    /// A terminal error found under the state lock closes the window too, and
    /// is returned in place of the batch: the held batch and the accumulation
    /// are discarded with it, and the error calls for a rescan of the vault. A
    /// coalescer that died is reported as a stopped watcher, so a heal never
    /// waits on a batch no coalescer is left to hand over.
    ///
    /// A vault root that moved is refused before the state lock is taken. That
    /// refusal leaves the window open, with any batch held for it still held;
    /// dropping the subscription releases the coalescer holding that batch.
    pub fn finish_heal(&self) -> Result<Batch, WatchError> {
        self.check_root_anchor()?;
        let (closed_before, work) = {
            let mut state = self.state.lock().expect("watch state poisoned");
            // The wait is the coalescer's suppression of a batch it took up
            // before the window opened. Suppression never waits on the
            // consumer, and its batch is handed over under this lock: held
            // unplaced while a window is open, and taken just below. A
            // coalescer that unwinds clears the mark on its way out.
            while state.closing {
                state = self.handoff.wait(state).expect("watch state poisoned");
            }
            // Closed under the state lock: a delivery cannot pass the arm's
            // gate and land in the batch this call is about to take, so an
            // arm's answer is always a live report, never the heal's own.
            self.first_heal.closed();
            let window_was_open = std::mem::replace(&mut state.healing, false);
            let closed_before = if window_was_open {
                state.unplaced.take()
            } else {
                None
            };
            // The coalescer waits on a batch held for the window, and goes on
            // once the window has taken it.
            self.handoff.notify_all();
            let terminal = state.take_terminal().or_else(|| {
                state
                    .coalescer_died
                    .then(|| WatchError::Backend("watcher stopped".into()))
            });
            if let Some(error) = terminal {
                state.pending.take();
                return Err(self.recorded_terminal_cause(error));
            }
            let root = state.root.clone();
            let ledger = state.ledger.clone();
            let work = state
                .pending
                .take()
                .map(|pending| (root, ledger, pending.into_batch()));
            (closed_before, work)
        };
        let _ = self
            .wake
            .as_ref()
            .expect("subscription wake sender present")
            .try_send(());
        let mut batch = closed_before.unwrap_or_default();
        if let Some((root, ledger, accumulated)) = work {
            batch.merge(suppress(&root, &ledger, accumulated));
            // Merging pre-window roots can cross the cap even when neither
            // accumulation crossed it at acceptance.
            if batch.rescans.contains(&RescanScope::Vault) {
                self.state
                    .lock()
                    .expect("watch state poisoned")
                    .build_authority
                    .invalidate();
            }
        }
        Ok(batch)
    }

    /// Observe the current control state without consuming it.
    pub fn state(&self) -> SubscriptionState {
        self.control
            .0
            .lock()
            .expect("watch control state poisoned")
            .clone()
    }

    /// Whether a settled batch is waiting in the delivery slot, observed
    /// without taking it.
    ///
    /// Built for this crate's tests and behind `induced-failure`: it is how a
    /// suite orders a change against the slot a heal window drains, where a
    /// receive would take the very batch under test.
    #[cfg(any(test, feature = "induced-failure"))]
    pub fn holds_a_settled_batch(&self) -> bool {
        self.state
            .lock()
            .expect("watch state poisoned")
            .settled_in_slot
            > 0
    }

    /// Receive one already-settled batch without waiting.
    ///
    /// With no heal window open, a batch waiting for room behind an empty
    /// delivery slot is received directly, so a receive reports no batch only
    /// when nothing settled is left to take.
    pub fn try_recv(&self) -> Result<Option<Batch>, WatchError> {
        let received = {
            let mut state = self.state.lock().expect("watch state poisoned");
            let received = self
                .batches
                .as_ref()
                .expect("subscription receiver present")
                .try_recv();
            match received {
                Ok(Ok(_)) => {
                    state.settled_in_slot -= 1;
                    // The slot has room again, for a batch the coalescer is
                    // holding behind it.
                    self.handoff.notify_all();
                    received
                }
                // Every batch waiting behind the slot is newer than what the
                // slot held, so an empty slot puts it next in order. The
                // coalescer holding it goes on once it is taken.
                Err(mpsc::TryRecvError::Empty) if !state.healing => match state.unplaced.take() {
                    Some(batch) => {
                        self.handoff.notify_all();
                        Ok(Ok(batch))
                    }
                    None => received,
                },
                _ => received,
            }
        };
        match received {
            Ok(Ok(batch)) => Ok(Some(batch)),
            Ok(Err(error)) => {
                let error = self.recorded_terminal_cause(error);
                // An unreadable anchor proves no coverage loss and must not
                // replace the queued backend error.
                if matches!(error, WatchError::Backend(_))
                    && let Err(detected @ WatchError::CoverageLost(_)) = self.root_anchor.check()
                {
                    return Err(self.record_terminal(detected));
                }
                Err(error)
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(WatchError::Backend("watcher stopped".into()))
            }
        }
    }

    /// The control state retains the terminal cause after its delivery has
    /// consumed the pending error, so later symptoms cannot replace it.
    fn recorded_terminal_cause(&self, detected: WatchError) -> WatchError {
        match self.state() {
            SubscriptionState::Terminal(existing) => preferred_terminal(Some(&existing), detected),
            _ => detected,
        }
    }

    /// Verify that the registered name still resolves to the directory this
    /// subscription covers, and make a mismatch terminal for every observer.
    /// Confirmed root loss supersedes a backend symptom; other causes stand.
    fn check_root_anchor(&self) -> Result<(), WatchError> {
        let Err(detected) = self.root_anchor.check() else {
            return Ok(());
        };
        Err(self.record_terminal(detected))
    }

    fn record_terminal(&self, detected: WatchError) -> WatchError {
        record_terminal(&self.state, &self.control, detected)
    }
}

/// Record the subscription's terminal cause regardless of which observer found
/// it. State and control retain it across delivery and heal-window consumption.
fn record_terminal(
    shared: &Arc<Mutex<State>>,
    control: &Arc<(Mutex<SubscriptionState>, Condvar)>,
    detected: WatchError,
) -> WatchError {
    let error = {
        let mut state = shared.lock().expect("watch state poisoned");
        let detected = preferred_terminal(state.terminal.as_ref(), detected);
        let error = match &*control.0.lock().expect("watch control state poisoned") {
            SubscriptionState::Terminal(existing) => preferred_terminal(Some(existing), detected),
            _ => detected,
        };
        state.terminal = Some(error.clone());
        state.build_authority.invalidate();
        #[cfg(any(test, feature = "induced-failure"))]
        {
            state.observation_revision = None;
        }
        error
    };
    publish_control(control, SubscriptionState::Terminal(error.clone()));
    error
}

fn wait_for_synchronization(
    control: &Arc<(Mutex<SubscriptionState>, Condvar)>,
    deadline: Duration,
) -> Result<(), WatchError> {
    let (state, changed) = &**control;
    let state = state.lock().expect("watch control state poisoned");
    let (mut state, _) = changed
        .wait_timeout_while(state, deadline, |state| {
            matches!(state, SubscriptionState::Synchronizing)
        })
        .expect("watch control state poisoned");
    match &*state {
        SubscriptionState::Live => Ok(()),
        SubscriptionState::Terminal(error) => Err(error.clone()),
        SubscriptionState::Synchronizing => {
            let error = WatchError::SynchronizationExpired;
            *state = SubscriptionState::Terminal(error.clone());
            changed.notify_all();
            Err(error)
        }
    }
}

fn publish_control(control: &Arc<(Mutex<SubscriptionState>, Condvar)>, next: SubscriptionState) {
    let (state, changed) = &**control;
    let mut state = state.lock().expect("watch control state poisoned");
    let next = match (&*state, next) {
        (SubscriptionState::Terminal(existing), SubscriptionState::Terminal(detected)) => {
            SubscriptionState::Terminal(preferred_terminal(Some(existing), detected))
        }
        (SubscriptionState::Terminal(_), _) => return,
        (_, next) => next,
    };
    if *state != next {
        *state = next;
        changed.notify_all();
    }
}

impl Subscription {
    #[cfg(feature = "induced-failure")]
    pub fn close_joined(mut self) -> Result<(), WatchError> {
        self.close_owned()
    }

    fn close_owned(&mut self) -> Result<(), WatchError> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .build_authority
            .close_admission();
        self.watcher.take();
        // Disconnect the delivery slot before joining the worker. A terminal
        // send blocked on the full slot fails, and a coalescer holding a batch,
        // whether for room in the slot or for a heal window still open, is
        // woken under the state lock to find the subscription gone. Backend
        // callbacks write only shared pending state, so delivery backpressure
        // never blocks event intake.
        self.batches.take();
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.unsubscribed = true;
            self.handoff.notify_all();
        }
        self.wake.take();
        if let Some(worker) = self.worker.take() {
            worker
                .join()
                .map_err(|_| WatchError::Backend("watcher worker panicked while joining".into()))?;
        }
        Ok(())
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let _ = self.close_owned();
    }
}

/// A cloneable recorder for outcomes produced by Norn's write kernel.
///
/// Recorder handles do not keep the subscription or platform watcher alive.
/// A host keeps one beside its attachment, and the one applier (Layer 4
/// plan-apply, `norn-host`'s `applier`) records every publication act through
/// it the moment it lands, ahead of the folder sync behind it, so writes made
/// through Norn can be hash-confirmed and suppressed when the watcher reports
/// them back. The attachment hands it to the applier each apply job runs.
#[derive(Clone)]
pub struct OwnWrites {
    ledger: Weak<Mutex<Ledger>>,
    root: PathBuf,
    normalizer: PathNormalizer,
}

impl OwnWrites {
    /// Records a publication act: a present after-state for a create or a
    /// replace, and absence for a removal.
    ///
    /// **Only an [`Act`] is recorded**, and the kernel makes one only for an
    /// act it made. A landing a re-send merely [confirmed](crate::Confirmed)
    /// caused no filesystem event, and an entry primed for one would absorb
    /// the next foreign change to that path — so there is no method that takes
    /// one. **It is recorded as the act lands**, ahead of the folder sync
    /// behind it: a batch settles once the stream has been quiet for
    /// [`QUIET_WINDOW`], and a sync can outlast that, so a record taken after
    /// it would let the act's own report settle unmatched. A move is two
    /// publications, a create at the destination and a removal at the source,
    /// and is recorded as the two. A respell is recorded at each of its steps,
    /// its first under the old spelling and its rename under the new: on a
    /// root that folds the two spellings are one ledger key, so an event
    /// reported under either is matched, and on one that does not a respell is
    /// never published.
    ///
    /// The act's path is read as vault-relative, or absolute beneath the
    /// watched vault root, so the act must come from a publication anchored at
    /// that root: a schema published outside the vault (ADR 0034) lands at a
    /// name relative to its own folder, and is not this ledger's to record. An
    /// absolute path outside the root is refused as [`PathError::Absolute`].
    pub fn acted(&self, act: &Act<'_>) -> Result<(), PathError> {
        let path = self.normalize(act.path)?;
        let expected = match act.after {
            AfterState::Present(state) => Expected::Present(state),
            AfterState::Absent => Expected::Absent,
        };
        self.record(path, expected);
        Ok(())
    }

    /// Clears every recorded own-write entry so tests can exercise ledger
    /// expiry without sleeping for [`OWN_WRITE_TTL`].
    #[cfg(feature = "test-support")]
    pub fn expire_all(&self) {
        if let Some(ledger) = self.ledger.upgrade() {
            ledger
                .lock()
                .expect("own-write ledger poisoned")
                .entries
                .clear();
        }
    }

    fn record(&self, path: NormalizedPath, expected: Expected) {
        let Some(ledger) = self.ledger.upgrade() else {
            return;
        };
        let published = path
            .as_path()
            .file_name()
            .map(OsStr::to_os_string)
            .unwrap_or_default();
        let folds = self.normalizer.case_sensitivity() == CaseSensitivity::Insensitive;
        let mut ledger = ledger.lock().expect("own-write ledger poisoned");
        let full = |ledger: &Ledger| {
            ledger.entries.len() + usize::from(!ledger.entries.contains_key(&path)) >= OWN_WRITE_CAP
        };
        if full(&ledger) {
            // Outcomes stand until they expire, matched or not, and only a
            // delivered batch prunes them otherwise: an expired outcome
            // matches nothing, so the cap weighs only the live ones. Pruning
            // here only at the cap keeps an ordinary record constant.
            let now = Instant::now();
            ledger
                .entries
                .retain(|_, entry| now.duration_since(entry.recorded) <= OWN_WRITE_TTL);
            if full(&ledger) {
                ledger.entries.clear();
                return;
            }
        }
        ledger
            .entries
            .insert(path, LedgerEntry::new(expected, published, folds));
    }

    fn normalize(&self, path: &Path) -> Result<NormalizedPath, PathError> {
        if path.is_absolute() {
            if let Ok(relative) = path.strip_prefix(&self.root) {
                return self.normalizer.normalize(relative);
            }
            // Write callers can retain `/var/...` while the watcher keeps the
            // canonical `/private/var/...` spelling reported by FSEvents. Do
            // not resolve the replaceable file itself: resolve its parent and
            // reattach the name, just as schema coverage does.
            let canonical = canonical_parent_path(path).map_err(|_| PathError::Absolute)?;
            let relative = canonical
                .strip_prefix(&self.root)
                .map_err(|_| PathError::Absolute)?;
            self.normalizer.normalize(relative)
        } else {
            self.normalizer.normalize(path)
        }
    }
}

/// Starts watching only after every requested coverage edge is installed.
///
/// This is the first stage of attach, not a declaration that an entry is ready:
/// the caller waits for [`Subscription::synchronize`], heals, and consumes all
/// resulting batches before exposing the entry as ready. Later batches remain
/// the same subscription's warm invalidation stream.
///
/// **Returning means coverage is installed, not that the subscription is
/// [`SubscriptionState::Live`].** Which of the two returning implies is the
/// backend's to say, and [`Subscription::synchronize`] is the one place a
/// caller asks. Once a subscription is live, every change from before its
/// edges were installed is either reported by the stream or already visible to
/// a read of the tree, so the heal that follows synchronization plus the
/// batches settling behind it leave no window a change can fall through.
///
/// `control` names the vault's in-vault control files besides the schema,
/// vault-relative: an event at or above one is reported though it lies beneath
/// a name the vault does not hold, such as `.norn`, so a control file's change
/// reaches the caller as a dirty root it can recognize.
pub fn watch(
    vault_root: &Path,
    schema_source: &Path,
    control: &[&Path],
) -> Result<(Subscription, OwnWrites), WatchError> {
    watch_with(vault_root, schema_source, control, false)
}

/// Starts polling coverage through the same backend-erased watch seam.
///
/// Layer 1 host registration uses this degraded-latency path for filesystems
/// whose native notification stream is unreliable. Backend event vocabulary
/// and construction remain private to this filesystem effect seam.
pub fn watch_polling(
    vault_root: &Path,
    schema_source: &Path,
    control: &[&Path],
) -> Result<(Subscription, OwnWrites), WatchError> {
    watch_with(vault_root, schema_source, control, true)
}

fn watch_with(
    vault_root: &Path,
    schema_source: &Path,
    control: &[&Path],
    poll: bool,
) -> Result<(Subscription, OwnWrites), WatchError> {
    establish(
        vault_root,
        schema_source,
        control,
        poll,
        // The one place the watcher fault seam is widened, and only under the
        // `induced-failure` feature: the bars over refused coverage, a stream
        // that fails or overflows, and a boundary that never arrives are stated
        // about a process the platform does not cooperate with, so the arm is
        // read from the environment that process was started with. Every other
        // caller of `establish` passes the arm it is stating a case over.
        WatchFaults::entry(),
    )
}

/// Establish coverage under `faults`, which say which of the watcher's own
/// boundaries fail rather than waiting for a platform that fails there.
#[allow(clippy::disallowed_methods)] // norn-fs owns vault path resolution.
fn establish(
    vault_root: &Path,
    schema_source: &Path,
    control: &[&Path],
    poll: bool,
    faults: WatchFaults,
) -> Result<(Subscription, OwnWrites), WatchError> {
    let registered_root = std::path::absolute(vault_root)
        .map_err(|error| WatchError::Backend(format!("cannot anchor vault root: {error}")))?;
    let registered_links = registered_link_names(&registered_root)?;
    // macOS FSEvents reports the canonical `/private/var/...` spelling even
    // when a caller registered `/var/...`. Keep registration and callback
    // classification in that same spelling without resolving the schema file
    // itself (its name is expected to be atomically replaced).
    let root = std::fs::canonicalize(&registered_root)
        .map_err(|error| WatchError::Backend(format!("cannot resolve vault root: {error}")))?;
    let root_identity = path_identity(&root)
        .map_err(|refusal| WatchError::Backend(refusal.to_string()))?
        .ok_or_else(|| WatchError::CoverageLost(root.clone()))?;
    let schema_source = canonical_schema_path(&registered_root, &root, schema_source)?;
    let normalizer =
        PathNormalizer::detect(&root).map_err(|error| WatchError::Backend(error.to_string()))?;
    let schema = schema_location(&root, &schema_source, &normalizer)?;
    let control = control
        .iter()
        .map(|path| {
            normalizer.normalize(path).map_err(|error| {
                WatchError::Backend(format!(
                    "control file {} names nothing inside the vault: {error}",
                    path.display()
                ))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    // Every coverage edge is decided before a backend resource exists, so a
    // plan this vault cannot express refuses without a watcher to tear down.
    let plan = coverage_plan(&root, &registered_links, &schema)?;
    let ledger = Arc::new(Mutex::new(Ledger::default()));
    let mut state = State::new(
        root.clone(),
        registered_root.clone(),
        registered_links,
        root_identity,
        normalizer.clone(),
        schema,
        ledger.clone(),
    );
    state.control = control;
    let shared = Arc::new(Mutex::new(state));
    let (wake_tx, wake_rx) = mpsc::sync_channel(1);
    // The queue is one delivered batch, the one the worker is handing over
    // behind it, and the bounded shared pending state. A stalled consumer
    // backpressures only this worker; callbacks keep merging into State and
    // widen to Rescan at the authored cap.
    let (batch_tx, batch_rx) = mpsc::sync_channel(1);
    let control = Arc::new((Mutex::new(SubscriptionState::Synchronizing), Condvar::new()));
    let callback_state = shared.clone();
    let callback_wake = wake_tx.clone();
    let callback_control = control.clone();
    // The two facts that make a delivery one a consumer sees as a live change:
    // this subscription has crossed its synchronization boundary, and the
    // consumer's first heal window over it has closed. The stream stage is
    // stated over such a delivery, so the arm answers nothing before both hold.
    let boundary = Boundary::default();
    let first_heal = HealWindow::default();
    let mut stream_arm = faults.stream_arm(boundary.clone(), first_heal.clone());
    let handler = move |result| {
        // The stream stage answers here, upstream of ingest and the coalescer,
        // by standing in place of the message the backend delivered: what a
        // stream that failed or overflowed is to the rest of the watcher is a
        // message arriving at this boundary. It asks the same state ingest is
        // about to fold into whether this delivery is one that reaches a batch
        // at all. An unarmed watch hands the delivery through unchanged.
        let result = stream_arm.answer(result, |event| folds_into_a_batch(&callback_state, event));
        // A backend failure is control state as well as the subscription's
        // last fact: a caller waiting on the boundary is waiting on this
        // thread, so it learns of the failure here rather than at the
        // deadline.
        if let Some(error) = ingest(&callback_state, result) {
            publish_control(&callback_control, SubscriptionState::Terminal(error));
        }
        let _ = callback_wake.try_send(());
    };
    let mut watcher: Box<dyn notify::Watcher + Send> = match poll {
        false => native_watcher(handler, &control, &faults, boundary.clone())?,
        true => Box::new(
            PollWatcher::new(
                handler,
                Config::default()
                    .with_poll_interval(Duration::from_millis(250))
                    // Polling compares size, mtime, ctime and inode on each tick
                    // and reads content only for changed entries. An edit that
                    // leaves all four unchanged is not reported by polling.
                    // The host's rolling heal closes that gap by re-hashing
                    // attached vaults independently of watcher reports. The
                    // increment re-hashes every reported path too.
                    .with_compare_contents(true)
                    // The vault walk never follows a link, so neither does
                    // the watch: a followed link that dangles fails every
                    // tick, and one that resolves covers a tree outside the
                    // vault.
                    .with_follow_symlinks(false),
            )
            .map_err(backend)?,
        ),
    };

    install(watcher.as_mut(), &plan, &faults)?;

    if registration_is_the_boundary(poll) {
        // Reached, whatever is published for it: an armed barrier withholds the
        // publication below, and the complete plan is registered from here
        // either way. This backend queues everything inside the registration
        // call, so the boundary really is the point past which every delivery
        // is a change that followed it.
        boundary.reached();
        let established = shared
            .lock()
            .expect("watch state poisoned")
            .terminal
            .clone()
            .map_or(SubscriptionState::Live, SubscriptionState::Terminal);
        match established {
            SubscriptionState::Live if faults.withholds_live() => {}
            established => publish_control(&control, established),
        }
    }

    let handoff = Arc::new(Condvar::new());
    let worker_state = shared.clone();
    let worker_handoff = handoff.clone();
    let worker = thread::spawn(move || {
        run_coalescer(worker_state, worker_handoff, wake_rx, batch_tx);
    });
    let sensitivity = normalizer.case_sensitivity();
    let owns = OwnWrites {
        ledger: Arc::downgrade(&ledger),
        root: root.clone(),
        normalizer,
    };
    Ok((
        Subscription {
            batches: Some(batch_rx),
            watcher: Some(watcher),
            worker: Some(worker),
            control,
            state: shared,
            handoff,
            wake: Some(wake_tx),
            faults,
            first_heal,
            root_anchor: RootAnchor {
                registered: registered_root,
                covered: root.clone(),
                identity: root_identity,
            },
            sensitivity,
        },
        owns,
    ))
}

/// Whether returning from bulk registration is itself the synchronization
/// boundary for the selected backend.
///
/// Polling answers yes on every platform: [`PollWatcher`] builds each edge's
/// initial snapshot synchronously inside registration, so the committed bulk
/// registration closes the baseline for the complete plan.
///
/// Native watching answers per platform. Where a backend establishes each
/// watch inside the registration call and queues everything after it — inotify
/// does — registration is the boundary. macOS FSEvents does not: its stream
/// starts asynchronously after the stream is created, and its boundary is the
/// event-history marker [`native_watcher`] installs, which is the only thing
/// that publishes [`SubscriptionState::Live`] there.
#[cfg(target_os = "macos")]
fn registration_is_the_boundary(poll: bool) -> bool {
    poll
}

#[cfg(not(target_os = "macos"))]
fn registration_is_the_boundary(_poll: bool) -> bool {
    true
}

/// Build the native backend behind whatever proof of coverage it can give.
///
/// On macOS the stream is created with the per-host event identifier read
/// here, before any coverage edge is installed. The stream therefore replays
/// the backlog the host had recorded past that reading, delivers it to the
/// handler, and then reports the history boundary — which is what publishes
/// [`SubscriptionState::Live`]. Identifiers come from one per-host source and
/// increase across every attached volume, so the one boundary covers the
/// complete plan, including an edge on another volume.
///
/// Nothing else publishes `Live` for this backend: an installed stream that
/// never reports its boundary leaves the subscription synchronizing until the
/// caller's deadline, which is a typed [`WatchError::SynchronizationExpired`]
/// rather than a subscription that claims coverage it cannot prove.
///
/// **What the boundary proves is that coverage is installed, not that the tree
/// is quiet.** See [`history_barrier`] for what the replay does and does not
/// account for.
#[cfg(target_os = "macos")]
fn native_watcher(
    handler: impl notify::EventHandler,
    control: &Arc<(Mutex<SubscriptionState>, Condvar)>,
    faults: &WatchFaults,
    boundary: Boundary,
) -> Result<Box<dyn notify::Watcher + Send>, WatchError> {
    let since = history_boundary(notify::fsevent::current_event_id())?;
    Ok(Box::new(
        notify::fsevent::FsEventWatcher::with_event_history(
            handler,
            since,
            history_barrier(control, faults, boundary),
        )
        .map_err(backend)?,
    ))
}

/// What the native macOS backend calls when its event-history replay is
/// complete, and the only thing that publishes `Live` for that backend.
///
/// It is also this platform's half of the barrier stage: an armed watch
/// withholds the publication here, exactly as one whose boundary is
/// registration withholds it there, so a barrier that never arrives is the same
/// fact on both platform paths.
///
/// # What this boundary does not exclude
///
/// It says the replay of the recorded backlog is finished. It does **not** say
/// every change already made to the tree has been delivered, and it cannot:
/// `FSEventsGetCurrentEventId` reports the last identifier *fseventsd assigned*,
/// and the daemon assigns one when it processes the kernel's notification
/// rather than when the syscall returned. A change whose syscall completed
/// before the reading can therefore be numbered after it, fall outside the
/// backlog, and arrive on the live side of this marker — and the daemon's
/// per-path coalescing can carry it there under a later identifier still.
///
/// Coverage is unaffected: such a delivery is folded into a batch and the tree
/// is reread, which is the same bias every other report gets. What it costs is
/// determinism for anything that wants *the* first live change, and the fault
/// seam's stream stage is the one such caller. That is why its arm waits for a
/// consumer's first heal window to close as well
/// ([`faults::HealWindow`]): the tail belongs to the establishment a heal takes
/// up, and past the heal, a delivery from before the watch carries nothing the
/// heal has not already taken up.
#[cfg(target_os = "macos")]
fn history_barrier(
    control: &Arc<(Mutex<SubscriptionState>, Condvar)>,
    faults: &WatchFaults,
    boundary: Boundary,
) -> impl Fn() + Send + Sync + 'static {
    let control = control.clone();
    let faults = faults.clone();
    move || {
        // Reached before anything is published for it, and whether or not
        // anything is: the replay is done and coverage is installed, which is
        // what the barrier stage is stated over.
        boundary.reached();
        if !faults.withholds_live() {
            publish_control(&control, SubscriptionState::Live);
        }
    }
}

/// The reading a native macOS stream may replay from.
///
/// Two readings are not boundaries. Zero means the host recorded no event to
/// start after, and replaying from it asks for every event the host still
/// holds. `u64::MAX` is the sentinel for starting at stream creation, which is
/// the window the barrier exists to close. Both refuse rather than watch
/// without proof; polling remains available as an explicit selection.
#[cfg(target_os = "macos")]
fn history_boundary(current: u64) -> Result<u64, WatchError> {
    match current {
        0 | u64::MAX => Err(WatchError::Backend(
            "macOS reported no usable event-history boundary, so native watching cannot prove \
             coverage"
                .into(),
        )),
        reading => Ok(reading),
    }
}

/// Why a recommended backend of this kind cannot serve a native registration.
///
/// Notify falls back to its polling backend where a platform offers no native
/// notification API. Building it here would give a caller that asked for
/// native watching the cost and latency of polling under a subscription that
/// reports itself live, and polling is an explicit selection through
/// [`watch_polling`]. Every other kind is a native backend whose registration
/// establishes each edge, which is the boundary this platform publishes.
#[cfg(not(target_os = "macos"))]
fn native_kind_refusal(kind: notify::WatcherKind) -> Option<WatchError> {
    matches!(kind, notify::WatcherKind::PollWatcher).then(|| {
        WatchError::Backend(
            "this platform recommends the polling backend for native watching, and polling is an \
             explicit selection rather than a substitution made for a caller"
                .into(),
        )
    })
}

#[cfg(not(target_os = "macos"))]
fn native_watcher(
    handler: impl notify::EventHandler,
    _control: &Arc<(Mutex<SubscriptionState>, Condvar)>,
    _faults: &WatchFaults,
    // Every non-macOS backend establishes each edge inside registration, so
    // `establish` says the boundary was reached there rather than here.
    _boundary: Boundary,
) -> Result<Box<dyn notify::Watcher + Send>, WatchError> {
    use notify::Watcher as _;

    if let Some(refusal) = native_kind_refusal(notify::RecommendedWatcher::kind()) {
        return Err(refusal);
    }
    Ok(Box::new(
        // As for polling: inotify following a link would install watches
        // across whatever tree an in-vault link points at.
        notify::RecommendedWatcher::new(handler, Config::default().with_follow_symlinks(false))
            .map_err(backend)?,
    ))
}

/// Every coverage edge one subscription installs, in registration order.
///
/// The vault tree is covered recursively. Its parent is covered
/// non-recursively for one fact the tree's own watch cannot report: the name
/// the root occupies, whose removal or rename is the end of coverage rather
/// than a change inside the vault. Each registration-owned symbolic-link name
/// in the root chain gets the same edge, so retargeting the root or one of its
/// symbolic-link ancestors is also terminal. A schema source outside the vault
/// adds its own parent, only when no earlier edge covers it.
fn coverage_plan(
    root: &Path,
    registered_links: &[PathBuf],
    schema: &SchemaLocation,
) -> Result<Vec<(PathBuf, RecursiveMode)>, WatchError> {
    let parent = root
        .parent()
        .ok_or_else(|| WatchError::Backend("vault root has no parent".into()))?;
    let mut plan = vec![
        (root.to_owned(), RecursiveMode::Recursive),
        (parent.to_owned(), RecursiveMode::NonRecursive),
    ];
    for link in registered_links {
        let link_parent = link
            .parent()
            .ok_or_else(|| WatchError::Backend("registered root link has no parent".into()))?;
        if !plan.iter().any(|(path, _)| path == link_parent) {
            plan.push((link_parent.to_owned(), RecursiveMode::NonRecursive));
        }
    }
    if let SchemaLocation::External {
        parent: schema_parent,
        ..
    } = schema
        && !plan.iter().any(|(path, _)| path == schema_parent)
    {
        plan.push((schema_parent.clone(), RecursiveMode::NonRecursive));
    }
    Ok(plan)
}

/// Symbolic-link names whose targets participate in the registered root.
///
/// Each parent becomes a nonrecursive coverage edge. A retarget of either the
/// leaf root link or an ancestor link then reaches the same identity recheck.
#[allow(clippy::disallowed_methods)] // norn-fs owns vault path resolution.
fn registered_link_names(root: &Path) -> Result<Vec<PathBuf>, WatchError> {
    let mut prefix = PathBuf::new();
    let mut links = Vec::new();
    for component in root.components() {
        prefix.push(component.as_os_str());
        let metadata = std::fs::symlink_metadata(&prefix).map_err(|error| {
            WatchError::Backend(format!(
                "cannot inspect registered vault root component {}: {error}",
                prefix.display()
            ))
        })?;
        if metadata.file_type().is_symlink()
            && let (Some(parent), Some(name)) = (prefix.parent(), prefix.file_name())
            // `/var` and `/tmp` are platform spellings on macOS, not
            // registration-owned edges. Their canonical spelling is already
            // used by every edge below them, and watching `/` for each vault
            // would turn machine-wide churn into watcher input.
            && registration_owns_link(&prefix)
        {
            let canonical_parent = std::fs::canonicalize(parent).map_err(|error| {
                WatchError::Backend(format!(
                    "cannot resolve registered root link parent {}: {error}",
                    parent.display()
                ))
            })?;
            links.push(canonical_parent.join(name));
        }
    }
    Ok(links)
}

fn registration_owns_link(link: &Path) -> bool {
    !is_platform_root_alias(link)
}

#[cfg(target_os = "macos")]
fn is_platform_root_alias(link: &Path) -> bool {
    ["/etc", "/home", "/tmp", "/var"]
        .into_iter()
        .any(|alias| link == Path::new(alias))
}

#[cfg(not(target_os = "macos"))]
fn is_platform_root_alias(_: &Path) -> bool {
    false
}

/// Install a whole coverage plan through the backend's bulk-registration seam.
///
/// A native backend can commit every edge together and avoid rebuilding its
/// event stream per edge. Notify's polling backend implements the same seam as
/// sequential registrations with a no-op commit; [`watch`] still exposes no
/// subscription until the whole plan is installed, so no intermediate prefix
/// of coverage reaches a caller.
///
/// **The batch is committed whether or not every edge was accepted.** A
/// `PathsMut` dropped without a commit leaves the watcher in a state notify
/// declines to specify — started, stopped, changes applied or ignored — so a
/// refused edge commits what was staged before it and then returns that first
/// refusal unchanged, path identity included. Partial coverage is never
/// returned as success: the caller of a failed install has a watcher whose
/// only sound use is to drop it, and dropping it is now deterministic.
fn install(
    watcher: &mut dyn notify::Watcher,
    plan: &[(PathBuf, RecursiveMode)],
    faults: &WatchFaults,
) -> Result<(), WatchError> {
    // The install stage stands ahead of the registration it simulates, and what
    // it simulates is the platform call's own typed answer: nothing is staged,
    // nothing is committed, and the refusal reaches the caller through the same
    // teardown a refused edge reaches it through.
    faults.registration()?;
    let mut paths = watcher.paths_mut();
    let refused = plan
        .iter()
        .find_map(|(path, mode)| paths.add(path, *mode).err());
    let committed = paths.commit();
    match refused {
        Some(error) => Err(backend(error)),
        None => committed.map_err(backend),
    }
}

#[allow(clippy::disallowed_methods)] // norn-fs owns vault/schema path resolution.
fn canonical_parent_path(path: &Path) -> Result<PathBuf, WatchError> {
    let parent = path
        .parent()
        .ok_or_else(|| WatchError::Backend("schema source has no parent".into()))?;
    let name = path
        .file_name()
        .ok_or_else(|| WatchError::Backend("schema source has no file name".into()))?;
    let parent = std::fs::canonicalize(parent).map_err(|error| {
        WatchError::Backend(format!("cannot resolve schema source parent: {error}"))
    })?;
    Ok(parent.join(name))
}

/// The schema source in the canonical spelling the watcher classifies by.
///
/// **An in-vault schema need not stand yet.** A vault that declares no schema
/// is watched over its default schema's path, whose folder may not exist
/// until the schema is written; its parent then cannot be resolved, and the
/// path is spelled under the canonical root by its place below the registered
/// one, which is all an in-vault schema's classification reads. A schema
/// outside the vault is resolved as before: its parent must stand.
///
/// Parent resolution follows links, including `.norn`. Host attachment refuses
/// a linked `.norn` before serving, so coverage through it cannot serve requests.
fn canonical_schema_path(
    registered_root: &Path,
    root: &Path,
    schema_source: &Path,
) -> Result<PathBuf, WatchError> {
    canonical_parent_path(schema_source).or_else(|refused| {
        schema_source
            .strip_prefix(registered_root)
            .map(|relative| root.join(relative))
            .map_err(|_| refused)
    })
}

fn backend(error: notify::Error) -> WatchError {
    WatchError::Backend(error.to_string())
}

#[derive(Clone, Debug)]
enum SchemaLocation {
    InVault(NormalizedPath),
    External {
        name: NormalizedPath,
        parent: PathBuf,
        normalizer: PathNormalizer,
    },
}

fn schema_location(
    root: &Path,
    schema: &Path,
    normalizer: &PathNormalizer,
) -> Result<SchemaLocation, WatchError> {
    if let Ok(relative) = schema.strip_prefix(root)
        && let Ok(path) = normalizer.normalize(relative)
    {
        return Ok(SchemaLocation::InVault(path));
    }
    let parent = schema
        .parent()
        .ok_or_else(|| WatchError::Backend("schema source has no parent".into()))?
        .to_owned();
    let schema_normalizer =
        PathNormalizer::detect(&parent).map_err(|error| WatchError::Backend(error.to_string()))?;
    let name = schema_normalizer
        .normalize(Path::new(schema.file_name().ok_or_else(|| {
            WatchError::Backend("schema source has no file name".into())
        })?))
        .map_err(|error| WatchError::Backend(error.to_string()))?;
    Ok(SchemaLocation::External {
        name,
        parent,
        normalizer: schema_normalizer,
    })
}

#[derive(Default)]
struct Ledger {
    entries: BTreeMap<NormalizedPath, LedgerEntry>,
}
struct LedgerEntry {
    expected: Expected,
    recorded: Instant,
    /// The final name the act published, as it spelled it.
    published: OsString,
    /// Whether the root folds case, so another spelling reaches this entry.
    folds: bool,
    /// Whether a report has matched this outcome already.
    matched: bool,
}

impl LedgerEntry {
    fn new(expected: Expected, published: OsString, folds: bool) -> LedgerEntry {
        LedgerEntry {
            expected,
            recorded: Instant::now(),
            published,
            folds,
            matched: false,
        }
    }

    #[cfg(test)]
    fn recorded_at(mut self, at: Instant) -> LedgerEntry {
        self.recorded = at;
        self
    }
}
#[derive(Clone, Copy)]
enum Expected {
    Present(PostState),
    Absent,
}

struct Pending {
    batch: Batch,
    first: Instant,
    last: Instant,
}

impl Pending {
    /// The accumulation this window carried, still open.
    ///
    /// Taking it is what says no further *report* belongs to it, which is not
    /// yet the moment coverage can be read: own-write suppression still has
    /// roots to take out of it, and coverage read over a set something is
    /// about to be removed from would have the removal carry away descendants
    /// no ledger entry was ever about. [`suppress`] closes it.
    fn into_batch(self) -> Batch {
        self.batch
    }
}
struct State {
    root: PathBuf,
    registered_root: PathBuf,
    registered_links: Vec<PathBuf>,
    root_identity: Identity,
    normalizer: PathNormalizer,
    exclusions: Exclusions,
    schema: SchemaLocation,
    /// The in-vault control files besides the schema. An event at or above
    /// one is a dirty root though it lies beneath a name the vault does not
    /// hold, so the caller still sees the control file change.
    control: Vec<NormalizedPath>,
    ledger: Arc<Mutex<Ledger>>,
    pending: Option<Pending>,
    build_authority: Arc<BuildProof>,
    // Accepted observations outlive every pending/heal/delivery transfer. None
    // is terminal or an unrepresentable revision, and can never become zero.
    #[cfg(any(test, feature = "induced-failure"))]
    observation_revision: Option<u64>,
    /// The sentinels settle barriers wrote, each with where to say ingest
    /// reached it. See [`BuildAuthority::settle_changes`].
    #[cfg(any(test, feature = "induced-failure"))]
    settle_barriers: Vec<(PathBuf, mpsc::Sender<()>)>,
    terminal: Option<WatchError>,
    healing: bool,
    /// The coalescer has taken the accumulation and is suppressing the batch
    /// it closes, which it hands over under this lock. Suppression never waits
    /// on the consumer.
    closing: bool,
    /// The batch the coalescer closed and has not placed in the delivery slot:
    /// waiting for room behind a full slot, or held for an open heal window.
    /// Any window open while it waits takes it as the window closes, whether
    /// the window was open when the batch was handed over or opened later.
    /// With no window open, a receive that finds the slot empty takes it. The
    /// coalescer closes no other batch while this one waits.
    unplaced: Option<Batch>,
    /// How many batches the delivery slot holds. Both ends of the slot move it
    /// under this lock, so it is exact whenever the lock is held.
    settled_in_slot: usize,
    /// The subscription is being dropped: no receive or heal window will take
    /// a batch again, including one held for a window left open.
    unsubscribed: bool,
    /// The coalescer thread unwound. A batch it had taken up is never handed
    /// over, and no terminal error follows it into the delivery slot, so the
    /// subscription carries no fact past this one.
    coalescer_died: bool,
    /// A terminal cause was taken for delivery. Control publishes it only
    /// after the lock is released, and the subscription never recovers, so a
    /// capture in that gap must refuse as it does once control is terminal.
    terminal_taken: bool,
}

impl State {
    /// Take the terminal cause for delivery, remembering that one was taken.
    fn take_terminal(&mut self) -> Option<WatchError> {
        let terminal = self.terminal.take();
        self.terminal_taken |= terminal.is_some();
        terminal
    }

    fn new(
        root: PathBuf,
        registered_root: PathBuf,
        registered_links: Vec<PathBuf>,
        root_identity: Identity,
        normalizer: PathNormalizer,
        schema: SchemaLocation,
        ledger: Arc<Mutex<Ledger>>,
    ) -> Self {
        let exclusions =
            Exclusions::new(&normalizer, &[]).expect("an empty root list refuses nothing");
        Self {
            root,
            registered_root,
            registered_links,
            root_identity,
            normalizer,
            exclusions,
            schema,
            control: Vec::new(),
            ledger,
            pending: None,
            build_authority: Arc::new(BuildProof::new()),
            #[cfg(any(test, feature = "induced-failure"))]
            observation_revision: Some(0),
            #[cfg(any(test, feature = "induced-failure"))]
            settle_barriers: Vec::new(),
            terminal: None,
            healing: false,
            closing: false,
            unplaced: None,
            settled_in_slot: 0,
            unsubscribed: false,
            coalescer_died: false,
            terminal_taken: false,
        }
    }
    fn batch(&mut self) -> &mut Batch {
        #[cfg(any(test, feature = "induced-failure"))]
        {
            self.observation_revision = self.observation_revision.and_then(|n| n.checked_add(1));
        }
        let now = Instant::now();
        let pending = self.pending.get_or_insert_with(|| Pending {
            batch: Batch::default(),
            first: now,
            last: now,
        });
        pending.last = now;
        &mut pending.batch
    }
    fn rescan(&mut self, scope: RescanScope) {
        self.build_authority.invalidate();
        let batch = self.batch();
        batch.rescans.insert(scope);
        if scope == RescanScope::Vault {
            batch.clear_vault_roots();
        }
    }
}

/// Whether a delivered event is an access, which is the one kind no batch
/// carries whatever path it names.
///
/// **Reading a covered path is a delivery on some backends.** inotify asks for
/// `IN_OPEN`, so every document the heal opens under live coverage arrives here
/// as an access; FSEvents reports no such thing. An access says nothing about
/// what any path holds, so no batch carries one — and the difference between
/// the backends is invisible above this crate for exactly that reason.
///
/// This is one half of what [`ingest`] discards and not the whole of it. What a
/// delivery *at a path* is worth is [`classify_path`]'s answer, and
/// [`folds_into_a_batch`] is where both halves are asked together.
fn is_an_access(event: &Event) -> bool {
    matches!(event.kind, EventKind::Access(_))
}

/// Whether the watcher folds `event` into a batch — [`ingest`]'s own rule,
/// asked without ingesting anything.
///
/// **The fault seam's stream arm asks it.** [`faults::StreamArm`] stands in
/// place of a delivery, upstream of ingest, and what it is stated over is a
/// delivery a consumer could act on: an arm spent on something ingest discards
/// would report a stream failure or an overflow over a delivery no consumer
/// ever hears about, and which deliveries those are differs per backend and per
/// tree. It is the same code rather than a second predicate because two
/// spellings of one rule drift, and the drift is invisible — it shows up only as
/// an armed case firing somewhere it was not stated over.
///
/// The lock is taken only where an arm is still owed: the caller checks what it
/// holds first, so an unarmed watch asks nothing here.
fn folds_into_a_batch(state: &Mutex<State>, event: &Event) -> bool {
    if is_an_access(event) {
        return false;
    }
    // A backend saying the path set is incomplete names no path and widens
    // every partition, which is the loudest thing a delivery can be.
    if event.need_rescan() || event.paths.is_empty() {
        return true;
    }
    let state = state.lock().expect("watch state poisoned");
    event
        .paths
        .iter()
        .any(|path| !classify_path(&state, event.kind, path).is_nothing())
}

/// Fold one backend delivery into shared state, reporting the terminal failure
/// the subscription now carries.
///
/// The report is the selected recorded cause rather than what this delivery
/// contributed: confirmed root loss supersedes a backend symptom, and a caller
/// waiting on synchronization needs that cause whichever delivery recorded it.
fn ingest(shared: &Arc<Mutex<State>>, result: notify::Result<Event>) -> Option<WatchError> {
    let mut state = shared.lock().expect("watch state poisoned");
    match result {
        Err(error) => {
            state.terminal.get_or_insert_with(|| backend(error));
        }
        Ok(event) if is_an_access(&event) => {}
        Ok(event) => {
            // A backend saying the path set is incomplete is the one report
            // that widens work to a rescan: an explicit rescan flag over
            // dropped events, or a delivery with no path to name at all.
            if event.need_rescan() || event.paths.is_empty() {
                state.rescan(RescanScope::Vault);
                state.rescan(RescanScope::Schema);
                return state.terminal.clone();
            }
            for path in event.paths {
                #[cfg(any(test, feature = "induced-failure"))]
                if let Some(at) = state
                    .settle_barriers
                    .iter()
                    .position(|(sentinel, _)| *sentinel == path)
                {
                    let (_, reached) = state.settle_barriers.swap_remove(at);
                    let _ = reached.send(());
                }
                let effect = classify_path(&state, event.kind, &path);
                let root_error = if effect.root_recheck {
                    let anchor = RootAnchor {
                        registered: state.registered_root.clone(),
                        covered: state.root.clone(),
                        identity: state.root_identity,
                    };
                    let proof = Arc::clone(&state.build_authority);
                    // Root identity performs I/O. The anchor is immutable, so
                    // release bookkeeping until that check has finished.
                    drop(state);
                    let error = anchor.check().err();
                    if error.is_some() {
                        proof.invalidate();
                    }
                    state = shared.lock().expect("watch state poisoned");
                    error
                } else {
                    None
                };
                ingest_effect(&mut state, event.kind, effect, root_error.as_ref());
            }
        }
    }
    if state.terminal.is_some() {
        state.build_authority.invalidate();
        #[cfg(any(test, feature = "induced-failure"))]
        {
            state.observation_revision = None;
        }
    }
    state.terminal.clone()
}

/// Whether a kind delivered at a watched directory's own path is a fact about
/// that directory entry and nothing below it.
///
/// The set is closed: the directory being created, a change to its metadata,
/// and the backend's unspecified modify. Every change to something inside the
/// directory arrives at the path that changed, so a kind in this set names no
/// dirty path at all. Access-only kinds never reach this predicate — both
/// callers of [`classify_path`] drop them before any path is examined.
///
/// Every other kind at that same path can replace what the directory holds
/// without one event per item — macOS reports a volume mounted over a watched
/// path as `Create(CreateKind::Other)`, which substitutes a whole tree — so
/// outside this set the delivery is a report that the path set below is no
/// longer known.
fn names_only_the_directory_entry(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(CreateKind::Folder)
            | EventKind::Modify(ModifyKind::Metadata(_))
            | EventKind::Modify(ModifyKind::Any)
    )
}

/// What one delivered path does to the watcher's account of the vault.
///
/// **Classifying is separate from applying because two questions ask it.**
/// [`ingest`] asks what to fold in; [`folds_into_a_batch`] asks whether
/// there is anything to fold in at all, on behalf of the fault seam's stream
/// arm, and it must not move any of the state the answer is read out of. One
/// classification answers both.
///
/// Nothing at all — every field at its default — is a path this watcher reports
/// nothing about: outside the vault and not its root's own name, outside the
/// schema, or refused by the vault's exclusions.
#[derive(Debug, Default, Eq, PartialEq)]
struct PathEffect {
    /// The path the coverage was installed over is not the entry's any more.
    coverage_lost: bool,
    /// The registered name changed and must still resolve to the covered root.
    root_recheck: bool,
    /// The vault partition's path set is no longer known.
    vault_rescan: bool,
    /// The schema partition's path set is no longer known.
    schema_rescan: bool,
    /// The schema source may hold something else.
    schema_dirty: bool,
    /// The vault-relative path a scoped increment starts from.
    dirty_root: Option<NormalizedPath>,
}

impl PathEffect {
    /// Whether this delivery changes nothing the watcher reports.
    fn is_nothing(&self) -> bool {
        *self == PathEffect::default()
    }
}

fn classify_path(state: &State, kind: EventKind, path: &Path) -> PathEffect {
    let mut effect = PathEffect::default();
    // Every kind at a registered link name rechecks, not only a removal or a
    // rename: the poll backend reports a link replaced by rename as a changed
    // stat on the name. The recheck compares identities, so an event that
    // left the target alone ends nothing.
    if state.registered_links.iter().any(|link| path == link) {
        effect.root_recheck = true;
        return effect;
    }
    if path == state.root {
        if kind.is_remove() || matches!(kind, EventKind::Modify(ModifyKind::Name(_))) {
            effect.coverage_lost = true;
            return effect;
        }
        // A kind naming only the root directory entry carries no dirty path,
        // and it is emphatically not a report that the path set is incomplete:
        // widening it would cost the full heal and publish watcher overflow
        // for an event that lost nothing. Anything else at the root can put a
        // different tree behind that name with no event per item, which is
        // exactly what [`RescanScope::Vault`] reports.
        effect.vault_rescan = !names_only_the_directory_entry(kind);
        return effect;
    }
    let root_name_relevant = state.root.parent().is_some_and(|parent| {
        path.parent() == Some(parent) && path.file_name() == state.root.file_name()
    });
    if root_name_relevant {
        effect.coverage_lost = true;
        return effect;
    }
    let (schema_dirty, schema_rescan) = match &state.schema {
        SchemaLocation::InVault(schema) => (
            path.strip_prefix(&state.root)
                .ok()
                .and_then(|p| state.normalizer.normalize(p).ok())
                // An event at or above the schema reaches it: the file itself,
                // or a directory whose replacement substitutes the file with
                // no event naming it. `NormalizedPath::starts_with` answers
                // both, on the vault's comparison key, so the configured
                // spelling and the reported one agree on case exactly as far
                // as the volume does.
                .is_some_and(|event| schema.starts_with(&event)),
            false,
        ),
        SchemaLocation::External {
            name,
            parent,
            normalizer,
        } => {
            if path == parent {
                // The schema's own parent directory is watched for one file,
                // so the same closed rule the vault root uses applies here: a
                // kind naming only that directory entry says nothing about the
                // schema source, and any other kind can replace what the
                // directory holds without naming the file.
                (false, !names_only_the_directory_entry(kind))
            } else {
                (
                    path.strip_prefix(parent)
                        .ok()
                        .and_then(|relative| normalizer.normalize(relative).ok())
                        .is_some_and(|event| event == *name),
                    false,
                )
            }
        }
    };
    effect.schema_rescan = schema_rescan;
    effect.schema_dirty = schema_dirty;

    let Ok(relative) = path.strip_prefix(&state.root) else {
        return effect;
    };
    let Ok(normalized) = state.normalizer.normalize(relative) else {
        effect.vault_rescan = true;
        return effect;
    };
    if state.exclusions.excludes(&normalized)
        && !state
            .control
            .iter()
            .any(|control| control.starts_with(&normalized))
    {
        return effect;
    }
    effect.dirty_root = Some(normalized);
    effect
}

/// Whether the path an event spells is one the tree still renders.
///
/// A removal, and the from-side of a rename a backend reports as two halves,
/// both name a path that is gone. Every other kind names one that stands —
/// including `RenameMode::Any`, which is what a backend reports when it cannot
/// say which half of a rename a path was, and which therefore has to be read as
/// the live side or a case flip would settle at the name that died. Where a
/// backend reports the dead half that way and reports it last, the batch
/// carries the dead name; [`Batch::vault_roots`] states that bound and what
/// converges it.
fn reported_spelling(kind: EventKind) -> Spelling {
    match kind {
        EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
            Spelling::Retired
        }
        _ => Spelling::Rendered,
    }
}

/// Fold one delivered path's effect into the batch this watcher is building.
fn ingest_effect(
    state: &mut State,
    kind: EventKind,
    effect: PathEffect,
    root_error: Option<&WatchError>,
) {
    let PathEffect {
        coverage_lost,
        root_recheck,
        vault_rescan,
        schema_rescan,
        schema_dirty,
        dirty_root,
    } = effect;
    if root_recheck {
        if let Some(error) = root_error {
            state.terminal = Some(preferred_terminal(state.terminal.as_ref(), error.clone()));
        }
        return;
    }
    if coverage_lost {
        let root = state.root.clone();
        state.terminal = Some(preferred_terminal(
            state.terminal.as_ref(),
            WatchError::CoverageLost(root),
        ));
        return;
    }
    if schema_rescan {
        state.rescan(RescanScope::Schema);
    }
    if schema_dirty {
        state.build_authority.invalidate();
        state.batch().schema_dirty = true;
    }
    if vault_rescan {
        state.rescan(RescanScope::Vault);
    }
    let Some(normalized) = dirty_root else {
        return;
    };
    state.build_authority.record(&normalized, kind);
    let batch = state.batch();
    if !batch.rescans.contains(&RescanScope::Vault) {
        batch.note_vault_root(normalized, reported_spelling(kind));
        if batch.vault_roots.len() >= DIRTY_ROOT_CAP {
            batch.clear_vault_roots();
            batch.rescans.insert(RescanScope::Vault);
            state.build_authority.invalidate();
        }
    }
}

fn run_coalescer(
    state: Arc<Mutex<State>>,
    handoff: Arc<Condvar>,
    wake: mpsc::Receiver<()>,
    output: mpsc::SyncSender<Result<Batch, WatchError>>,
) {
    let _exit = CoalescerExit {
        state: &state,
        handoff: &handoff,
    };
    loop {
        let wait = {
            let locked = state.lock().expect("watch state poisoned");
            if locked.healing {
                Duration::from_secs(3600)
            } else if locked.terminal.is_some() {
                Duration::ZERO
            } else if let Some(p) = &locked.pending {
                let at = std::cmp::min(p.last + QUIET_WINDOW, p.first + MAX_BATCH_AGE);
                at.saturating_duration_since(Instant::now())
            } else {
                Duration::from_secs(3600)
            }
        };
        // A ready wake must not outrank a hard deadline. Under continuous
        // churn the capacity-one channel may always be readable; receiving and
        // looping unconditionally would then postpone a batch forever despite
        // MAX_BATCH_AGE.
        if !wait.is_zero() {
            match wake.recv_timeout(wait) {
                Ok(()) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
        let work = {
            let mut locked = state.lock().expect("watch state poisoned");
            if locked.healing {
                Ok(None)
            } else if let Some(error) = locked.take_terminal() {
                Err(error)
            } else {
                let root = locked.root.clone();
                let ledger = locked.ledger.clone();
                let taken = locked
                    .pending
                    .take()
                    .map(|pending| (root, ledger, pending.into_batch()));
                locked.closing = taken.is_some();
                Ok(taken)
            }
        };
        match work {
            Err(error) => {
                let _ = output.send(Err(error));
                return;
            }
            Ok(Some((root, ledger, batch))) => {
                // Filesystem observation for suppression is deliberately
                // outside both watcher locks. A large own-written file must not
                // block the backend callback from recording newer events, and
                // one slow hash must not prevent write outcomes from entering
                // the ledger.
                let batch = suppress(&root, &ledger, batch);
                if !hand_over(&state, &handoff, &output, batch) {
                    return;
                }
            }
            Ok(None) => {}
        }
    }
}

/// Clears [`State::closing`] when the coalescer thread leaves
/// [`run_coalescer`], by return or by unwind, and records an unwind as
/// [`State::coalescer_died`].
///
/// A return never leaves the mark set, but an unwind out of suppression does,
/// and a closing heal waits on that mark. Clearing it here is what lets that
/// heal return. The state lock is taken even when poisoned, because a poisoned
/// state lock is one way the coalescer unwinds.
struct CoalescerExit<'a> {
    state: &'a Mutex<State>,
    handoff: &'a Condvar,
}

impl Drop for CoalescerExit<'_> {
    fn drop(&mut self) {
        let mut locked = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        locked.closing = false;
        locked.coalescer_died |= thread::panicking();
        if locked.coalescer_died {
            locked.build_authority.invalidate();
        }
        self.handoff.notify_all();
    }
}

/// Hand one closed batch over: into the delivery slot, or, while a heal window
/// is open or the slot is full, into [`State::unplaced`] until it can move.
/// Reports whether the consumer is still there: a dropped subscription ends the
/// wait even with a heal window open.
///
/// A batch only ever enters the slot under the state lock and only while no
/// heal window is open, which is what lets a window treat the slot as closed to
/// batches for its whole length: [`Subscription::begin_heal`] takes the same
/// lock, and a batch that meets an open window is held for it. The terminal
/// error is the one exception: the coalescer sends it outside the lock, and it
/// can enter the slot while a window is open. The batch is out of the
/// coalescer's hands the moment this takes the lock, so a closing window never
/// waits on a consumer to make room. The coalescer then waits, releasing the
/// lock, until a receive makes room or takes the batch, or the closing window
/// takes it; the backend callback is never held behind a slow consumer.
fn hand_over(
    state: &Mutex<State>,
    handoff: &Condvar,
    output: &mpsc::SyncSender<Result<Batch, WatchError>>,
    batch: Batch,
) -> bool {
    let mut locked = state.lock().expect("watch state poisoned");
    locked.closing = false;
    locked.unplaced = Some(batch);
    handoff.notify_all();
    loop {
        if locked.unsubscribed {
            return false;
        }
        if !locked.healing
            && let Some(batch) = locked.unplaced.take()
        {
            match output.try_send(Ok(batch)) {
                Ok(()) => {
                    locked.settled_in_slot += 1;
                    return true;
                }
                Err(mpsc::TrySendError::Full(refused)) => {
                    locked.unplaced =
                        Some(refused.expect("the slot hands back the batch it refused"));
                }
                Err(mpsc::TrySendError::Disconnected(_)) => return false,
            }
        }
        if locked.unplaced.is_none() {
            // Taken by the heal window it was held for, or by a receive that
            // found the slot empty.
            return true;
        }
        locked = handoff.wait(locked).expect("watch state poisoned");
    }
}

/// Drop the roots an own write accounts for, and close what is left.
///
/// This is the last edit a delivered batch takes, which is why coverage is read
/// here rather than where the accumulation was taken: a suppressed root is one
/// the batch no longer carries, and a covering root dropped after it had
/// subsumed a descendant would take that descendant's fact with it — a fact no
/// ledger entry was ever about.
///
/// **A match keeps its entry until the entry expires.** FSEvents can report
/// one write in two deliveries, and the second report of a path still holding
/// what was published is the same write. A report that finds the path changed
/// ends the entry: what was published no longer stands there.
///
/// **A repeat match of a present file on a folding root also asks the
/// volume's spelling.** Two
/// spellings are one entry there, so a foreign case-only rename leaves the
/// bytes the entry compares; a repeat report is the echo only where the
/// folder still stores the published name. A first match takes the content
/// comparison alone, as it did before entries outlived it, and a volume that
/// cannot answer a stored name delivers the repeat report, which heals
/// nothing it should not.
fn suppress(root: &Path, ledger: &Arc<Mutex<Ledger>>, mut batch: Batch) -> Batch {
    let now = Instant::now();
    let candidates: BTreeMap<_, _> = {
        let mut ledger = ledger.lock().expect("own-write ledger poisoned");
        ledger
            .entries
            .retain(|_, entry| now.duration_since(entry.recorded) <= OWN_WRITE_TTL);
        batch
            .vault_roots
            .iter()
            .filter_map(|path| {
                ledger.entries.get(path).map(|entry| {
                    // An absent path has no spelling to respell: a foreign
                    // create at any spelling makes it present, which the
                    // content comparison already refuses.
                    let respellable = entry.matched
                        && entry.folds
                        && matches!(entry.expected, Expected::Present(_));
                    let published = respellable.then(|| entry.published.clone());
                    (path.clone(), (entry.expected, entry.recorded, published))
                })
            })
            .collect()
    };
    let mut changed = Vec::new();
    let mut first_matches = Vec::new();
    batch.vault_roots.retain(|path| {
        let Some((expected, recorded, published)) = candidates.get(path) else {
            return true;
        };
        let full = root.join(path.as_path());
        let echo = matches_expected(&full, expected)
            && published
                .as_deref()
                .is_none_or(|published| stores_the_published_spelling(&full, published));
        if !echo {
            changed.push((path.clone(), *recorded));
        } else if published.is_none() {
            first_matches.push((path.clone(), *recorded));
        }
        !echo
    });
    if !changed.is_empty() || !first_matches.is_empty() {
        // An act recorded since the comparison is a newer write, not the one
        // this report compared, so only the compared entry moves.
        let mut ledger = ledger.lock().expect("own-write ledger poisoned");
        for (path, recorded) in changed {
            if ledger
                .entries
                .get(&path)
                .is_some_and(|entry| entry.recorded == recorded)
            {
                ledger.entries.remove(&path);
            }
        }
        for (path, recorded) in first_matches {
            if let Some(entry) = ledger.entries.get_mut(&path)
                && entry.recorded == recorded
            {
                entry.matched = true;
            }
        }
    }
    batch
        .retired
        .retain(|path| batch.vault_roots.contains(path));
    batch.close();
    batch
}

/// Whether the folder holding `full` stores its entry under `published`.
/// A volume that cannot answer, or an entry that cannot be opened, answers no.
fn stores_the_published_spelling(full: &Path, published: &OsStr) -> bool {
    let (Some(folder), Some(name)) = (full.parent(), full.file_name()) else {
        return false;
    };
    let Ok(folder) = rustix::fs::open(
        folder,
        crate::open::anchor_flags(),
        rustix::fs::Mode::empty(),
    ) else {
        return false;
    };
    crate::stored::stored_name_at(folder.as_fd(), name).is_some_and(|stored| stored == published)
}

#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // norn-fs owns vault handles and stat.
fn matches_expected(path: &Path, expected: &Expected) -> bool {
    match expected {
        Expected::Absent => match std::fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Ok(_) | Err(_) => false,
        },
        Expected::Present(expected) => {
            let Ok(mut file) = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)
            else {
                return false;
            };
            let Ok(metadata) = file.metadata() else {
                return false;
            };
            if !metadata.is_file() {
                return false;
            }
            if metadata.len() != expected.len || metadata.modified().ok() != Some(expected.mtime) {
                return false;
            }
            uncounted_echo_hashed_from(&mut file)
                .is_ok_and(|(hash, len)| hash == expected.content_hash && len == expected.len)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::faults::{Answer, Stage};
    use super::*;
    use notify::event::{
        AccessKind, AccessMode, CreateKind, DataChange, Flag, MetadataKind, ModifyKind, RemoveKind,
        RenameMode,
    };

    use crate::ContentHash;
    use crate::identity::post_state;
    use crate::path::CaseSensitivity;
    use crate::scratch::Scratch;

    fn normalizer() -> PathNormalizer {
        PathNormalizer::detect(Path::new(".")).expect("working directory has case evidence")
    }

    fn state() -> Arc<Mutex<State>> {
        let root = PathBuf::from("/vault");
        let normalizer = normalizer();
        Arc::new(Mutex::new(State::new(
            root.clone(),
            root,
            Vec::new(),
            Identity { dev: 0, ino: 0 },
            normalizer.clone(),
            SchemaLocation::InVault(normalizer.normalize(Path::new("schema.yml")).unwrap()),
            Arc::new(Mutex::new(Ledger::default())),
        )))
    }

    fn external_schema(parent: &str) -> SchemaLocation {
        let normalizer = normalizer();
        SchemaLocation::External {
            name: normalizer.normalize(Path::new("schema.yml")).unwrap(),
            parent: PathBuf::from(parent),
            normalizer,
        }
    }

    fn state_with(schema: SchemaLocation) -> Arc<Mutex<State>> {
        Arc::new(Mutex::new(State::new(
            PathBuf::from("/vault"),
            PathBuf::from("/vault"),
            Vec::new(),
            Identity { dev: 0, ino: 0 },
            normalizer(),
            schema,
            Arc::new(Mutex::new(Ledger::default())),
        )))
    }

    /// A state whose in-vault schema is `schema`, on a vault with stated case
    /// behavior, so a case names the spellings and the behavior judging them
    /// rather than inheriting the volume this suite happens to run on.
    fn state_with_in_vault_schema(sensitivity: CaseSensitivity, schema: &str) -> Arc<Mutex<State>> {
        let normalizer = PathNormalizer::for_sensitivity(sensitivity);
        Arc::new(Mutex::new(State::new(
            PathBuf::from("/vault"),
            PathBuf::from("/vault"),
            Vec::new(),
            Identity { dev: 0, ino: 0 },
            normalizer.clone(),
            SchemaLocation::InVault(normalizer.normalize(Path::new(schema)).unwrap()),
            Arc::new(Mutex::new(Ledger::default())),
        )))
    }

    /// The batch a delivery hands a consumer, taken the way the coalescer takes
    /// it: the accumulation, then suppression, then the close suppression ends
    /// with.
    ///
    /// Coverage is the whole batch's answer rather than each report's, and it
    /// is read past the last edit the batch takes — so a case about which roots
    /// survive reads what a consumer is handed and not what the accumulation
    /// was holding part-way through.
    fn settled(state: &Arc<Mutex<State>>) -> Batch {
        let (root, ledger, pending) = {
            let mut locked = state.lock().expect("watch state poisoned");
            (
                locked.root.clone(),
                locked.ledger.clone(),
                locked.pending.take().expect("a pending batch"),
            )
        };
        suppress(&root, &ledger, pending.into_batch())
    }

    /// Every kind that names only a watched directory entry, and one of each
    /// shape that does not.
    ///
    /// The second list is what keeps the first closed: a kind moved from one
    /// list to the other fails whichever case reads it, so widening the
    /// benign set cannot pass silently.
    const NAMES_ONLY_THE_DIRECTORY: &[EventKind] = &[
        EventKind::Create(CreateKind::Folder),
        EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)),
        EventKind::Modify(ModifyKind::Metadata(MetadataKind::Permissions)),
        EventKind::Modify(ModifyKind::Any),
    ];

    /// Kinds at a watched directory's own path that can put different content
    /// behind it with no event per item. `Create(CreateKind::Other)` is the
    /// one macOS reports for a volume mounted over the watched path.
    const REPLACES_WHAT_THE_DIRECTORY_HOLDS: &[EventKind] = &[
        EventKind::Create(CreateKind::Other),
        EventKind::Create(CreateKind::Any),
        EventKind::Create(CreateKind::File),
        EventKind::Modify(ModifyKind::Data(DataChange::Any)),
        EventKind::Modify(ModifyKind::Other),
        EventKind::Any,
        EventKind::Other,
    ];

    #[test]
    fn the_plan_covers_the_vault_tree_and_the_name_the_root_occupies() {
        let normalizer = normalizer();
        let in_vault =
            SchemaLocation::InVault(normalizer.normalize(Path::new("schema.yml")).unwrap());
        assert_eq!(
            coverage_plan(Path::new("/vaults/notes"), &[], &in_vault,).unwrap(),
            [
                (PathBuf::from("/vaults/notes"), RecursiveMode::Recursive),
                (PathBuf::from("/vaults"), RecursiveMode::NonRecursive),
            ]
        );
    }

    #[test]
    fn a_registered_name_in_another_parent_adds_one_coverage_edge() {
        let normalizer = normalizer();
        let in_vault =
            SchemaLocation::InVault(normalizer.normalize(Path::new("schema.yml")).unwrap());

        assert_eq!(
            coverage_plan(
                Path::new("/targets/notes"),
                &[PathBuf::from("/registered/current")],
                &in_vault,
            )
            .unwrap(),
            [
                (PathBuf::from("/targets/notes"), RecursiveMode::Recursive),
                (PathBuf::from("/targets"), RecursiveMode::NonRecursive),
                (PathBuf::from("/registered"), RecursiveMode::NonRecursive),
            ]
        );
    }

    #[test]
    fn a_root_level_custom_link_is_a_registration_owned_edge() {
        assert!(registration_owns_link(Path::new("/vault")));
    }

    #[test]
    fn a_root_level_registered_name_adds_the_filesystem_root_edge() {
        let normalizer = normalizer();
        let in_vault =
            SchemaLocation::InVault(normalizer.normalize(Path::new("schema.yml")).unwrap());

        assert_eq!(
            coverage_plan(
                Path::new("/targets/notes"),
                &[PathBuf::from("/vault")],
                &in_vault,
            )
            .unwrap(),
            [
                (PathBuf::from("/targets/notes"), RecursiveMode::Recursive),
                (PathBuf::from("/targets"), RecursiveMode::NonRecursive),
                (PathBuf::from("/"), RecursiveMode::NonRecursive),
            ]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_platform_aliases_are_not_registration_owned_edges() {
        for alias in ["/etc", "/home", "/tmp", "/var"] {
            assert!(!registration_owns_link(Path::new(alias)));
        }
    }

    /// A native backend reports a link retarget as a rename and the poll
    /// backend as a changed stat, so every kind at the name rechecks the root.
    #[test]
    fn an_event_at_a_distinct_registered_name_rechecks_the_root() {
        let state = state();
        state.lock().unwrap().registered_links = vec![PathBuf::from("/registered/current")];

        for kind in [
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
            EventKind::Remove(RemoveKind::Any),
            EventKind::Create(CreateKind::Any),
            EventKind::Modify(ModifyKind::Metadata(MetadataKind::WriteTime)),
            EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)),
        ] {
            let effect = classify_path(
                &state.lock().unwrap(),
                kind,
                Path::new("/registered/current"),
            );

            assert_eq!(
                effect,
                PathEffect {
                    root_recheck: true,
                    ..PathEffect::default()
                },
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_rootless_vault_path_is_refused_before_any_backend_exists() {
        let normalizer = normalizer();
        let in_vault =
            SchemaLocation::InVault(normalizer.normalize(Path::new("schema.yml")).unwrap());
        assert!(matches!(
            coverage_plan(Path::new("/"), &[], &in_vault),
            Err(WatchError::Backend(_))
        ));
    }

    #[test]
    fn an_external_schema_adds_the_one_edge_the_vault_plan_does_not_reach() {
        assert_eq!(
            coverage_plan(
                Path::new("/vaults/notes"),
                &[],
                &external_schema("/etc/norn/schemas")
            )
            .unwrap(),
            [
                (PathBuf::from("/vaults/notes"), RecursiveMode::Recursive),
                (PathBuf::from("/vaults"), RecursiveMode::NonRecursive),
                (
                    PathBuf::from("/etc/norn/schemas"),
                    RecursiveMode::NonRecursive
                ),
            ]
        );
    }

    #[test]
    fn an_external_schema_beside_the_vault_root_adds_no_edge() {
        assert_eq!(
            coverage_plan(Path::new("/vaults/notes"), &[], &external_schema("/vaults"),).unwrap(),
            [
                (PathBuf::from("/vaults/notes"), RecursiveMode::Recursive),
                (PathBuf::from("/vaults"), RecursiveMode::NonRecursive),
            ]
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn polling_registration_publishes_live_only_after_the_complete_plan_scan() {
        let scratch = Scratch::new("polling-synchronization");
        let vault = scratch.path("vault");
        let schema_parent = scratch.path("schema");
        std::fs::create_dir_all(&vault).unwrap();
        std::fs::create_dir_all(&schema_parent).unwrap();
        let schema = schema_parent.join("vault.yml");
        std::fs::write(&schema, "version: 1\n").unwrap();

        let (subscription, _) = watch_polling(&vault, &schema, &[]).unwrap();

        assert_eq!(subscription.state(), SubscriptionState::Live);
        assert_eq!(subscription.synchronize(Duration::ZERO), Ok(()));
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn the_heal_window_returns_unsettled_facts_before_ready_can_be_published() {
        let scratch = Scratch::new("heal-window");
        let vault = scratch.path("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let schema = vault.join("schema.yml");
        std::fs::write(&schema, "version: 1\n").unwrap();
        let (subscription, _) = watch_polling(&vault, &schema, &[]).unwrap();
        subscription.begin_heal();
        let observed_root = subscription.state.lock().unwrap().root.clone();

        ingest(
            &subscription.state,
            Ok(Event::new(EventKind::Modify(ModifyKind::Any))
                .add_path(observed_root.join("during.md"))),
        );

        let observed = subscription.finish_heal().unwrap();
        assert_eq!(
            observed
                .vault_roots()
                .iter()
                .map(|path| path.as_path())
                .collect::<Vec<_>>(),
            [Path::new("during.md")]
        );
    }

    /// Fold one report naming `name` into the subscription's accumulation and
    /// wake the coalescer, without waiting on anything.
    fn reported(subscription: &Subscription, name: &str) {
        let observed_root = subscription.state.lock().unwrap().root.clone();
        ingest(
            &subscription.state,
            Ok(Event::new(EventKind::Modify(ModifyKind::Any)).add_path(observed_root.join(name))),
        );
        let _ = subscription.wake.as_ref().unwrap().try_send(());
    }

    /// Fold one report naming `name` into the subscription's accumulation, wake
    /// the coalescer, and wait for it to hand over the batch it closes.
    ///
    /// The accumulation is empty until the report lands and is taken only by
    /// the coalescer, which marks itself closing as it takes it and clears the
    /// mark once the batch is handed over. Seeing both clear is therefore this
    /// batch in the delivery slot, waiting behind it for room, or held for an
    /// open heal window.
    fn closed_by_the_coalescer(subscription: &Subscription, name: &str) {
        reported(subscription, name);
        norn_testkit::wait::wait_until(
            &format!("the coalescer to hand over the batch naming `{name}`"),
            watch_budget(),
            || {
                let state = subscription.state.lock().unwrap();
                if state.pending.is_none() && !state.closing {
                    norn_testkit::wait::Observed::Met(())
                } else {
                    norn_testkit::wait::Observed::pending(format!(
                        "accumulation open: {}, closing: {}",
                        state.pending.is_some(),
                        state.closing
                    ))
                }
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));
    }

    /// A polling subscription whose delivery slot holds a batch naming
    /// `placed.md`, with a batch naming `held.md` closed and waiting behind it.
    ///
    /// The slot holds one batch, so the coalescer cannot place the second one
    /// it closes until a consumer takes the first: the construction holds a
    /// closed, unplaced batch without a pause.
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_batch_waiting_behind_the_slot(label: &str) -> (Scratch, Subscription) {
        let scratch = Scratch::new(label);
        let vault = scratch.path("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let schema = vault.join("schema.yml");
        std::fs::write(&schema, "version: 1\n").unwrap();
        let (subscription, _) = watch_polling(&vault, &schema, &[]).unwrap();
        closed_by_the_coalescer(&subscription, "placed.md");
        closed_by_the_coalescer(&subscription, "held.md");
        assert!(subscription.holds_a_settled_batch());
        (scratch, subscription)
    }

    /// Run `step` over the subscription on a thread of its own and hand both
    /// back, so a step that never returns fails the case at the watch budget
    /// instead of hanging it.
    fn returned<T: Send + 'static>(
        subscription: Subscription,
        what: &str,
        step: impl FnOnce(&Subscription) -> T + Send + 'static,
    ) -> (Subscription, T) {
        let (done, returned) = mpsc::channel();
        thread::spawn(move || {
            let outcome = step(&subscription);
            let _ = done.send((subscription, outcome));
        });
        returned
            .recv_timeout(watch_budget().work())
            .unwrap_or_else(|_| panic!("{what} did not return"))
    }

    /// Receive until a batch arrives, within the watch budget.
    fn received(subscription: &Subscription, what: &str) -> Batch {
        norn_testkit::wait::wait_until(what, watch_budget(), || match subscription.try_recv() {
            Ok(Some(batch)) => norn_testkit::wait::Observed::Met(batch),
            other => norn_testkit::wait::Observed::pending(format!("{other:?}")),
        })
        .unwrap_or_else(|failure| panic!("{failure}"))
    }

    /// **No batch enters the delivery slot while a heal window is open.** A
    /// consumer reports what it takes out of the slot during its heal ahead of
    /// the window's own facts, and what the slot holds after the window as
    /// newer than both — so a batch the coalescer closed before the window
    /// opened, but had not yet placed, belongs to the heal, ahead of the
    /// window's accumulation. Once the window has taken that batch, the
    /// coalescer goes on to the changes that follow it.
    #[test]
    fn a_batch_closed_before_a_heal_window_reaches_the_heal_and_not_the_slot() {
        let (_scratch, subscription) = a_batch_waiting_behind_the_slot("heal-window-closed-before");

        subscription.begin_heal();
        let placed = subscription
            .try_recv()
            .unwrap()
            .expect("the batch placed before the window");
        assert_eq!(subscription.try_recv(), Ok(None));
        let healed = subscription.finish_heal().unwrap();

        assert!(names(&placed, "placed.md"), "{placed:?}");
        assert!(names(&healed, "held.md"), "{healed:?}");
        assert!(!subscription.holds_a_settled_batch());
        assert_eq!(subscription.try_recv(), Ok(None));

        closed_by_the_coalescer(&subscription, "after.md");
        let after = received(&subscription, "the batch closed after the window");
        assert!(names(&after, "after.md"), "{after:?}");
    }

    /// **A heal window takes the batch waiting behind a full slot even when
    /// its consumer receives nothing during it.** The slot keeps the batch it
    /// held when the window opened, and the waiting batch is the heal's.
    #[test]
    fn a_heal_that_receives_nothing_still_takes_the_batch_waiting_behind_the_slot() {
        let (_scratch, subscription) = a_batch_waiting_behind_the_slot("heal-window-no-receive");

        subscription.begin_heal();
        let (subscription, healed) = returned(subscription, "the closing heal", |subscription| {
            subscription.finish_heal().unwrap()
        });

        assert!(names(&healed, "held.md"), "{healed:?}");
        let placed = subscription.try_recv().unwrap().expect("the placed batch");
        assert!(names(&placed, "placed.md"), "{placed:?}");
        assert_eq!(subscription.try_recv(), Ok(None));
    }

    /// **On a folding vault a heal keeps the window's spelling over that of
    /// the batch held for it.** The held batch closed before the window
    /// opened, so where the two name one identity at two spellings, the
    /// window's is the later report and the one the tree renders.
    ///
    /// The subscription folds at the case behavior its state carries, so the
    /// case states a folding vault on a volume of either kind.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_heal_keeps_the_windows_spelling_over_the_batch_held_for_it() {
        let scratch = Scratch::new("heal-window-spelling");
        let vault = scratch.path("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let schema = vault.join("schema.yml");
        std::fs::write(&schema, "version: 1\n").unwrap();
        let (subscription, _) = watch_polling(&vault, &schema, &[]).unwrap();
        subscription.state.lock().unwrap().normalizer =
            PathNormalizer::for_sensitivity(CaseSensitivity::Insensitive);
        closed_by_the_coalescer(&subscription, "placed.md");
        closed_by_the_coalescer(&subscription, "flip.md");
        assert!(subscription.holds_a_settled_batch());

        subscription.begin_heal();
        reported(&subscription, "FLIP.md");
        let healed = subscription.finish_heal().unwrap();

        let flipped: Vec<_> = healed
            .vault_roots()
            .iter()
            .map(|root| root.as_path())
            .filter(|path| path.to_string_lossy().eq_ignore_ascii_case("flip.md"))
            .collect();
        assert_eq!(flipped, [Path::new("FLIP.md")], "{healed:?}");
    }

    /// **Receiving until no batch is reported takes every settled batch**,
    /// the one waiting behind the slot included, with no wait for the coalescer
    /// to move it in.
    #[test]
    fn receiving_until_no_batch_takes_the_batch_waiting_behind_the_slot() {
        let (_scratch, subscription) = a_batch_waiting_behind_the_slot("slot-drained");

        let placed = subscription.try_recv().unwrap().expect("the placed batch");
        let held = subscription
            .try_recv()
            .unwrap()
            .expect("the batch waiting behind the slot");

        assert!(names(&placed, "placed.md"), "{placed:?}");
        assert!(names(&held, "held.md"), "{held:?}");
        assert_eq!(subscription.try_recv(), Ok(None));
        assert!(!subscription.holds_a_settled_batch());
    }

    /// **Closing a heal with no window open returns at once**, and takes
    /// nothing a window would have: the batch waiting behind the full slot is
    /// still the slot's, in order behind the one the slot holds.
    #[test]
    fn a_heal_closed_with_no_window_open_leaves_the_waiting_batch_to_the_slot() {
        let (_scratch, subscription) = a_batch_waiting_behind_the_slot("heal-window-unopened");

        let (subscription, healed) = returned(subscription, "the unopened heal", |subscription| {
            subscription.finish_heal().unwrap()
        });

        assert!(!names(&healed, "held.md"), "{healed:?}");
        let placed = subscription.try_recv().unwrap().expect("the placed batch");
        assert!(names(&placed, "placed.md"), "{placed:?}");
        let held = received(&subscription, "the batch waiting behind the slot");
        assert!(names(&held, "held.md"), "{held:?}");
    }

    /// **A closing heal waits out the suppression of a batch the coalescer
    /// took up before the window opened**, and returns that batch. Returning
    /// without it would leave the batch to reach the slot after the window,
    /// older than the heal's facts it trails.
    ///
    /// Suppression takes the own-write ledger's lock, so holding that lock
    /// pins the coalescer inside it with the batch taken and not handed over.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_closing_heal_waits_out_the_suppression_of_a_batch_taken_before_its_window() {
        let scratch = Scratch::new("heal-window-suppressing");
        let vault = scratch.path("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let schema = vault.join("schema.yml");
        std::fs::write(&schema, "version: 1\n").unwrap();
        let (subscription, _) = watch_polling(&vault, &schema, &[]).unwrap();
        let ledger = subscription.state.lock().unwrap().ledger.clone();
        let suppression = ledger.lock().unwrap();
        reported(&subscription, "suppressing.md");
        norn_testkit::wait::wait_until(
            "the coalescer to take the batch up",
            watch_budget(),
            || {
                let state = subscription.state.lock().unwrap();
                if state.pending.is_none() && state.closing {
                    norn_testkit::wait::Observed::Met(())
                } else {
                    norn_testkit::wait::Observed::pending("the accumulation is still open")
                }
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));

        subscription.begin_heal();
        let (done, finished) = mpsc::channel();
        thread::spawn(move || {
            let healed = subscription.finish_heal();
            let _ = done.send((subscription, healed));
        });
        // A closing heal that does not wait returns inside this grace; one
        // that waits cannot return inside it at all. The grace decides only
        // how surely the first is caught, never whether the second passes.
        let early = finished.recv_timeout(watch_budget().probe());
        // Released before anything is asserted: the subscription's drop joins
        // the coalescer this lock pins.
        drop(suppression);
        let returned_early = early.is_ok();
        let (subscription, healed) = early
            .or_else(|_| finished.recv_timeout(watch_budget().work()))
            .expect("the heal to close once suppression finished");

        let healed = healed.unwrap();
        assert!(
            !returned_early,
            "the heal closed while the batch taken before it was being suppressed: {healed:?}"
        );
        assert!(names(&healed, "suppressing.md"), "{healed:?}");
        assert!(!subscription.holds_a_settled_batch());
        assert_eq!(subscription.try_recv(), Ok(None));
    }

    /// **Dropping a subscription releases a coalescer waiting behind the full
    /// delivery slot**, so the drop's join returns.
    #[test]
    fn dropping_a_subscription_releases_a_coalescer_waiting_behind_the_slot() {
        let (_scratch, subscription) = a_batch_waiting_behind_the_slot("slot-drop");

        dropped_within_the_budget(subscription);
    }

    /// **Dropping a subscription with a heal window open releases a coalescer
    /// holding a batch for that window**, so the drop's join returns. No
    /// window outlives its subscription.
    #[test]
    fn dropping_a_subscription_with_a_heal_window_open_releases_the_coalescer_holding_its_batch() {
        let (_scratch, subscription) = a_batch_waiting_behind_the_slot("heal-window-drop");

        subscription.begin_heal();

        dropped_within_the_budget(subscription);
    }

    /// **A heal refused because the vault root moved leaves a subscription
    /// that still drops**, releasing a coalescer holding a batch for the
    /// window the refusal left open.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_heal_refused_by_a_moved_root_leaves_a_subscription_that_drops() {
        let (scratch, subscription) = a_batch_waiting_behind_the_slot("heal-window-root-moved");
        subscription.begin_heal();
        let placed = subscription.try_recv().unwrap().expect("the placed batch");
        let vault = scratch.path("vault");
        std::fs::rename(&vault, scratch.path("moved-vault")).unwrap();
        std::fs::create_dir(&vault).unwrap();

        let refused = subscription.finish_heal();

        assert!(names(&placed, "placed.md"), "{placed:?}");
        assert!(
            matches!(refused, Err(WatchError::CoverageLost(_))),
            "{refused:?}"
        );
        dropped_within_the_budget(subscription);
    }

    /// Drop the subscription on a thread of its own, failing the case if the
    /// drop's join has not returned within the watch budget.
    fn dropped_within_the_budget(subscription: Subscription) {
        let (done, dropped) = mpsc::channel();
        thread::spawn(move || {
            drop(subscription);
            let _ = done.send(());
        });

        dropped
            .recv_timeout(watch_budget().work())
            .expect("the drop to join the coalescer");
    }

    /// **A heal closes over a coalescer that died suppressing a batch it took
    /// up**, and reports the watcher stopped. That batch is never handed over,
    /// so a closing heal that waited for it would wait forever.
    ///
    /// Suppression locks the own-write ledger, so a ledger poisoned by a writer
    /// that panicked while holding it unwinds the coalescer there, with the
    /// batch taken and not handed over.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_heal_closes_over_a_coalescer_that_died_suppressing_a_batch() {
        let scratch = Scratch::new("heal-window-coalescer-died");
        let vault = scratch.path("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let schema = vault.join("schema.yml");
        std::fs::write(&schema, "version: 1\n").unwrap();
        let (subscription, _) = watch_polling(&vault, &schema, &[]).unwrap();
        let ledger = subscription.state.lock().unwrap().ledger.clone();
        let _ = thread::spawn(move || {
            let _held = ledger.lock().unwrap();
            panic!("a writer panics while holding the own-write ledger");
        })
        .join();
        reported(&subscription, "suppressing.md");
        norn_testkit::wait::wait_until("the coalescer to die suppressing", watch_budget(), || {
            if subscription.worker.as_ref().unwrap().is_finished() {
                norn_testkit::wait::Observed::Met(())
            } else {
                norn_testkit::wait::Observed::pending("the coalescer is running")
            }
        })
        .unwrap_or_else(|failure| panic!("{failure}"));

        subscription.begin_heal();
        let (subscription, healed) = returned(subscription, "the closing heal", |subscription| {
            subscription.finish_heal()
        });

        assert!(matches!(healed, Err(WatchError::Backend(_))), "{healed:?}");
        dropped_within_the_budget(subscription);
    }

    /// **A heal already waiting out a suppression returns when the coalescer
    /// dies inside it**, and reports the watcher stopped. The batch under
    /// suppression is never handed over, so the only thing that ends the wait
    /// is the coalescer saying it left.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_waiting_heal_returns_when_the_coalescer_dies_suppressing_its_batch() {
        let scratch = Scratch::new("heal-window-coalescer-dies-while-waited-on");
        let vault = scratch.path("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let schema = vault.join("schema.yml");
        std::fs::write(&schema, "version: 1\n").unwrap();
        let (subscription, _) = watch_polling(&vault, &schema, &[]).unwrap();
        let ledger = subscription.state.lock().unwrap().ledger.clone();
        let (held, holding) = mpsc::channel();
        let (panic_now, told) = mpsc::channel::<()>();
        let writer = thread::spawn(move || {
            let _held = ledger.lock().unwrap();
            let _ = held.send(());
            let _ = told.recv();
            panic!("a writer panics while holding the own-write ledger");
        });
        holding.recv().expect("the writer to hold the ledger");
        reported(&subscription, "suppressing.md");
        norn_testkit::wait::wait_until(
            "the coalescer to take the batch up",
            watch_budget(),
            || {
                if subscription.state.lock().unwrap().closing {
                    norn_testkit::wait::Observed::Met(())
                } else {
                    norn_testkit::wait::Observed::pending("the coalescer is not suppressing")
                }
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));

        subscription.begin_heal();
        let (done, finished) = mpsc::channel();
        thread::spawn(move || {
            let healed = subscription.finish_heal();
            let _ = done.send((subscription, healed));
        });
        let early = finished.recv_timeout(watch_budget().probe());
        assert!(
            early.is_err(),
            "the heal closed while a batch was being suppressed"
        );
        drop(panic_now);
        let _ = writer.join();
        let (subscription, healed) = finished
            .recv_timeout(watch_budget().work())
            .expect("the heal to return once the coalescer died");

        assert!(matches!(healed, Err(WatchError::Backend(_))), "{healed:?}");
        dropped_within_the_budget(subscription);
    }

    /// **A heal closed after the coalescer delivered its terminal error
    /// reports no second failure.** That error is the subscription's last
    /// fact, and a coalescer that returned after delivering it left no batch
    /// behind for the heal to wait on.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_heal_closed_after_a_delivered_terminal_error_reports_no_second_failure() {
        let scratch = Scratch::new("heal-window-after-terminal");
        let vault = scratch.path("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let schema = vault.join("schema.yml");
        std::fs::write(&schema, "version: 1\n").unwrap();
        let (subscription, _) = watch_polling(&vault, &schema, &[]).unwrap();
        subscription.state.lock().unwrap().terminal = Some(WatchError::CoverageLost(vault.clone()));
        let _ = subscription.wake.as_ref().unwrap().try_send(());
        norn_testkit::wait::wait_until(
            "the coalescer to deliver and return",
            watch_budget(),
            || {
                if subscription.worker.as_ref().unwrap().is_finished() {
                    norn_testkit::wait::Observed::Met(())
                } else {
                    norn_testkit::wait::Observed::pending("the coalescer is running")
                }
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));

        subscription.begin_heal();

        assert_eq!(
            subscription.try_recv(),
            Err(WatchError::CoverageLost(vault.clone()))
        );
        let healed = subscription.finish_heal();
        assert!(healed.is_ok(), "{healed:?}");
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn the_heal_window_surfaces_terminal_loss_before_any_ready_handoff() {
        let scratch = Scratch::new("heal-terminal");
        let vault = scratch.path("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let schema = vault.join("schema.yml");
        std::fs::write(&schema, "version: 1\n").unwrap();
        let (subscription, _) = watch_polling(&vault, &schema, &[]).unwrap();
        subscription.begin_heal();
        subscription.state.lock().unwrap().terminal =
            Some(WatchError::Backend("lost during heal".into()));

        assert_eq!(
            subscription.finish_heal(),
            Err(WatchError::Backend("lost during heal".into()))
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_heal_reports_confirmed_root_loss_over_a_backend_error() {
        let (scratch, subscription) = a_batch_waiting_behind_the_slot("backend-before-root-loss");
        let vault = scratch.path("vault");
        let covered = subscription.covered_root().to_owned();
        let moved = scratch.path("moved-vault");
        subscription.begin_heal();
        let error = ingest(
            &subscription.state,
            Err(
                notify::Error::io(std::io::Error::from(std::io::ErrorKind::NotFound))
                    .add_path(vault.clone()),
            ),
        )
        .unwrap();
        assert!(matches!(error, WatchError::Backend(_)));
        publish_control(&subscription.control, SubscriptionState::Terminal(error));
        std::fs::rename(&vault, &moved).unwrap();
        std::fs::create_dir(&vault).unwrap();

        assert_eq!(
            subscription.finish_heal(),
            Err(WatchError::CoverageLost(covered.clone()))
        );
        assert_eq!(
            subscription.state(),
            SubscriptionState::Terminal(WatchError::CoverageLost(covered.clone()))
        );
        assert_eq!(
            subscription.synchronize(Duration::ZERO),
            Err(WatchError::CoverageLost(covered))
        );
        dropped_within_the_budget(subscription);
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn synchronization_reports_confirmed_root_loss_over_a_backend_error() {
        let (scratch, subscription) = a_batch_waiting_behind_the_slot("sync-backend-root-loss");
        let vault = scratch.path("vault");
        let covered = subscription.covered_root().to_owned();
        subscription.begin_heal();
        let error = ingest(
            &subscription.state,
            Err(
                notify::Error::io(std::io::Error::from(std::io::ErrorKind::NotFound))
                    .add_path(vault.clone()),
            ),
        )
        .unwrap();
        publish_control(&subscription.control, SubscriptionState::Terminal(error));
        std::fs::rename(&vault, scratch.path("moved-vault")).unwrap();

        assert_eq!(
            subscription.synchronize(Duration::ZERO),
            Err(WatchError::CoverageLost(covered.clone()))
        );
        assert_eq!(
            subscription.state(),
            SubscriptionState::Terminal(WatchError::CoverageLost(covered))
        );
        dropped_within_the_budget(subscription);
    }

    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_queued_backend_error(label: &str) -> (Scratch, Subscription, WatchError) {
        let scratch = Scratch::new(label);
        let vault = scratch.path("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let schema = vault.join("schema.yml");
        std::fs::write(&schema, "version: 1\n").unwrap();
        let (subscription, _) = watch_polling(&vault, &schema, &[]).unwrap();
        let error = ingest(
            &subscription.state,
            Err(
                notify::Error::io(std::io::Error::from(std::io::ErrorKind::NotFound))
                    .add_path(vault),
            ),
        )
        .unwrap();
        publish_control(
            &subscription.control,
            SubscriptionState::Terminal(error.clone()),
        );
        wait_for_terminal_delivery(&subscription);
        (scratch, subscription, error)
    }

    /// Order assertions after the terminal error has left pending state and
    /// entered the delivery slot, without consuming that error.
    fn wait_for_terminal_delivery(subscription: &Subscription) {
        let _ = subscription.wake.as_ref().unwrap().try_send(());
        norn_testkit::wait::wait_until("the queued terminal error", watch_budget(), || {
            if subscription.worker.as_ref().unwrap().is_finished() {
                norn_testkit::wait::Observed::Met(())
            } else {
                norn_testkit::wait::Observed::pending("the coalescer is running")
            }
        })
        .unwrap();
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn receiving_a_queued_backend_error_reports_confirmed_root_loss() {
        for restore in [false, true] {
            let (scratch, subscription, _) = a_queued_backend_error("queued-backend-root-loss");
            let vault = scratch.path("vault");
            let covered = subscription.covered_root().to_owned();
            let moved = scratch.path("moved-vault");
            std::fs::rename(&vault, &moved).unwrap();
            if restore {
                assert_eq!(
                    subscription.finish_heal(),
                    Err(WatchError::CoverageLost(covered.clone()))
                );
                std::fs::rename(&moved, &vault).unwrap();
            }

            assert_eq!(
                subscription.try_recv(),
                Err(WatchError::CoverageLost(covered.clone())),
                "root restored: {restore}"
            );
            assert_eq!(
                subscription.state(),
                SubscriptionState::Terminal(WatchError::CoverageLost(covered))
            );
            dropped_within_the_budget(subscription);
        }
    }

    #[test]
    fn receiving_a_queued_backend_error_preserves_it_when_the_root_is_unchanged() {
        let (_scratch, subscription, error) =
            a_queued_backend_error("queued-backend-root-unchanged");

        assert_eq!(subscription.try_recv(), Err(error.clone()));
        assert_eq!(subscription.state(), SubscriptionState::Terminal(error));
        dropped_within_the_budget(subscription);
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_synchronization_expiry_precedes_a_later_root_anchor_loss() {
        let (scratch, subscription) = a_batch_waiting_behind_the_slot("expiry-before-root-loss");
        subscription.begin_heal();
        subscription.state.lock().unwrap().terminal = Some(WatchError::SynchronizationExpired);
        publish_control(
            &subscription.control,
            SubscriptionState::Terminal(WatchError::SynchronizationExpired),
        );
        std::fs::rename(scratch.path("vault"), scratch.path("moved-vault")).unwrap();

        assert_eq!(
            subscription.finish_heal(),
            Err(WatchError::SynchronizationExpired)
        );
        assert_eq!(
            subscription.synchronize(Duration::ZERO),
            Err(WatchError::SynchronizationExpired)
        );
        assert_eq!(
            subscription.state(),
            SubscriptionState::Terminal(WatchError::SynchronizationExpired)
        );
        dropped_within_the_budget(subscription);
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_registered_link_loss_overrides_a_backend_error_even_after_the_link_is_restored() {
        use std::os::unix::fs::symlink;

        let scratch = Scratch::new("registered-link-backend-root-loss");
        let real = scratch.path("real");
        let other = scratch.path("other");
        let link = scratch.path("registered-vault");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        symlink(&real, &link).unwrap();
        let schema = real.join("schema.yml");
        std::fs::write(&schema, "version: 1\n").unwrap();
        let (subscription, _) = watch_polling(&link, &schema, &[]).unwrap();
        let covered = subscription.covered_root().to_owned();
        let registered_link = subscription.state.lock().unwrap().registered_links[0].clone();
        subscription.begin_heal();
        let backend = ingest(
            &subscription.state,
            Err(notify::Error::generic("backend symptom")),
        )
        .unwrap();
        publish_control(&subscription.control, SubscriptionState::Terminal(backend));
        std::fs::remove_file(&link).unwrap();
        symlink(&other, &link).unwrap();
        let loss = ingest(
            &subscription.state,
            Ok(Event::new(EventKind::Remove(RemoveKind::Any)).add_path(registered_link)),
        )
        .unwrap();
        publish_control(&subscription.control, SubscriptionState::Terminal(loss));
        std::fs::remove_file(&link).unwrap();
        symlink(&real, &link).unwrap();

        assert_eq!(
            subscription.finish_heal(),
            Err(WatchError::CoverageLost(covered.clone()))
        );
        assert_eq!(
            subscription.state(),
            SubscriptionState::Terminal(WatchError::CoverageLost(covered))
        );
        dropped_within_the_budget(subscription);
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_root_lifecycle_loss_overrides_a_backend_error_even_after_the_root_is_restored() {
        let (scratch, subscription) = a_batch_waiting_behind_the_slot("root-event-backend-loss");
        let vault = scratch.path("vault");
        let moved = scratch.path("moved-vault");
        let covered = subscription.covered_root().to_owned();
        subscription.begin_heal();
        let backend = ingest(
            &subscription.state,
            Err(notify::Error::generic("backend symptom")),
        )
        .unwrap();
        publish_control(&subscription.control, SubscriptionState::Terminal(backend));
        std::fs::rename(&vault, &moved).unwrap();
        let loss = ingest(
            &subscription.state,
            Ok(Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(covered.clone())),
        )
        .unwrap();
        publish_control(&subscription.control, SubscriptionState::Terminal(loss));
        std::fs::rename(&moved, &vault).unwrap();

        assert_eq!(
            subscription.finish_heal(),
            Err(WatchError::CoverageLost(covered.clone()))
        );
        assert_eq!(
            subscription.state(),
            SubscriptionState::Terminal(WatchError::CoverageLost(covered))
        );
        dropped_within_the_budget(subscription);
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn an_anchor_io_refusal_does_not_replace_a_queued_backend_error_or_leave_a_second_failure() {
        let scratch = Scratch::new("queued-backend-anchor-io");
        let parent = scratch.path("registered-parent");
        let moved = scratch.path("moved-parent");
        std::fs::create_dir(&parent).unwrap();
        std::os::unix::fs::symlink(scratch.path("vault"), parent.join("vault")).unwrap();
        let schema = scratch.path("vault/schema.yml");
        std::fs::write(&schema, "version: 1\n").unwrap();
        let (mut subscription, _) = watch_polling(&parent.join("vault"), &schema, &[]).unwrap();
        let backend = ingest(
            &subscription.state,
            Err(notify::Error::generic("unrelated backend failure")),
        )
        .unwrap();
        publish_control(
            &subscription.control,
            SubscriptionState::Terminal(backend.clone()),
        );
        wait_for_terminal_delivery(&subscription);
        subscription.watcher.take();
        std::fs::rename(&parent, &moved).unwrap();
        std::fs::write(&parent, "a file cannot be traversed").unwrap();
        assert!(matches!(
            subscription.root_anchor.check(),
            Err(WatchError::Backend(_))
        ));

        let received = subscription.try_recv();
        std::fs::remove_file(&parent).unwrap();
        std::fs::rename(&moved, &parent).unwrap();

        assert_eq!(received, Err(backend.clone()));
        assert_eq!(subscription.state(), SubscriptionState::Terminal(backend));
        assert_eq!(subscription.finish_heal(), Ok(Batch::default()));
        dropped_within_the_budget(subscription);
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_delivered_expiry_precedes_callback_root_loss_even_after_the_root_is_restored() {
        for restore in [false, true] {
            let scratch = Scratch::new("delivered-expiry-root-loss");
            let vault = scratch.path("vault");
            let moved = scratch.path("moved-vault");
            std::fs::create_dir_all(&vault).unwrap();
            let schema = vault.join("schema.yml");
            std::fs::write(&schema, "version: 1\n").unwrap();
            let registered = scratch.path("registered-vault");
            std::os::unix::fs::symlink(&vault, &registered).unwrap();
            let (mut subscription, _) = watch_polling(&registered, &schema, &[]).unwrap();
            let registered_link = subscription.state.lock().unwrap().registered_links[0].clone();
            subscription.state.lock().unwrap().terminal = Some(WatchError::SynchronizationExpired);
            publish_control(
                &subscription.control,
                SubscriptionState::Terminal(WatchError::SynchronizationExpired),
            );
            wait_for_terminal_delivery(&subscription);
            subscription.watcher.take();
            assert_eq!(
                subscription.try_recv(),
                Err(WatchError::SynchronizationExpired)
            );
            std::fs::rename(&vault, &moved).unwrap();
            let loss = ingest(
                &subscription.state,
                Ok(Event::new(EventKind::Remove(RemoveKind::Any)).add_path(registered_link)),
            )
            .unwrap();
            publish_control(&subscription.control, SubscriptionState::Terminal(loss));
            if restore {
                std::fs::rename(&moved, &vault).unwrap();
            }

            assert_eq!(
                subscription.finish_heal(),
                Err(WatchError::SynchronizationExpired),
                "root restored: {restore}"
            );
            assert_eq!(
                subscription.state(),
                SubscriptionState::Terminal(WatchError::SynchronizationExpired)
            );
            assert_eq!(
                subscription.synchronize(Duration::ZERO),
                Err(WatchError::SynchronizationExpired)
            );
            dropped_within_the_budget(subscription);
        }
    }

    /// **The bar under the native barrier.** Returning from registration is
    /// not the synchronization boundary on macOS.
    ///
    /// The forbidden shape is publishing `Live` once the coverage plan is
    /// installed, the way polling may. The FSEvents stream starts after it is
    /// created, so a subscription that called itself live there would be
    /// claiming observation of a window nothing was watching.
    #[cfg(target_os = "macos")]
    #[test]
    fn native_registration_is_not_the_synchronization_boundary() {
        assert!(
            !registration_is_the_boundary(false),
            "native macOS registration was treated as the synchronization boundary, which \
             publishes Live over the window before the stream starts"
        );
        assert!(registration_is_the_boundary(true));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn registration_establishes_every_edge_on_this_platform() {
        assert!(registration_is_the_boundary(false));
        assert!(registration_is_the_boundary(true));
    }

    /// **One registration never switches from native watching to polling.**
    /// A platform whose recommended backend is the polling fallback refuses.
    ///
    /// The forbidden shape is building that fallback here. It would give a
    /// caller of [`watch`] the poll interval's latency and the poll scan's
    /// cost under a subscription reporting itself live, and it would hide the
    /// absence of a native backend behind coverage that still looks correct.
    /// Polling is reached through [`watch_polling`] and nowhere else.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_recommended_backend_that_is_polling_refuses_a_native_registration() {
        assert!(matches!(
            native_kind_refusal(notify::WatcherKind::PollWatcher),
            Some(WatchError::Backend(_))
        ));
        for kind in [
            notify::WatcherKind::Inotify,
            notify::WatcherKind::Kqueue,
            notify::WatcherKind::Fsevent,
            notify::WatcherKind::ReadDirectoryChangesWatcher,
        ] {
            assert!(native_kind_refusal(kind).is_none(), "{kind:?}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn only_the_history_marker_publishes_live_for_the_native_backend() {
        let control = Arc::new((Mutex::new(SubscriptionState::Synchronizing), Condvar::new()));
        let marker = history_barrier(&control, &WatchFaults::default(), Boundary::default());

        assert_eq!(
            *control.0.lock().unwrap(),
            SubscriptionState::Synchronizing,
            "coverage was live before the event-history replay reported its boundary"
        );
        marker();
        assert_eq!(*control.0.lock().unwrap(), SubscriptionState::Live);
    }

    /// **An armed barrier withholds the publication on this platform path
    /// too.** The native backend publishes `Live` from the event-history
    /// marker and nowhere else, so a marker that published anyway would leave
    /// the arm meaning one thing on macOS and another everywhere else.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_armed_barrier_withholds_the_native_history_marker() {
        let control = Arc::new((Mutex::new(SubscriptionState::Synchronizing), Condvar::new()));
        let boundary = Boundary::default();
        let marker = history_barrier(
            &control,
            &WatchFaults::at(&[(Stage::Barrier, Answer::Expires)]),
            boundary.clone(),
        );

        marker();

        assert_eq!(
            *control.0.lock().unwrap(),
            SubscriptionState::Synchronizing,
            "an armed barrier published the boundary it withholds"
        );
        assert!(
            boundary.was_reached(),
            "a withheld publication left the boundary unreached, which takes the \
             stream stage away from a watch whose barrier is armed"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn expiry_during_the_history_replay_survives_a_late_marker() {
        let control = Arc::new((Mutex::new(SubscriptionState::Synchronizing), Condvar::new()));
        let marker = history_barrier(&control, &WatchFaults::default(), Boundary::default());

        assert_eq!(
            wait_for_synchronization(&control, Duration::ZERO),
            Err(WatchError::SynchronizationExpired)
        );
        marker();

        assert_eq!(
            *control.0.lock().unwrap(),
            SubscriptionState::Terminal(WatchError::SynchronizationExpired)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_reading_that_is_not_a_boundary_refuses_native_watching() {
        for reading in [0, u64::MAX] {
            assert!(
                matches!(history_boundary(reading), Err(WatchError::Backend(_))),
                "reading {reading} was accepted as an event-history boundary"
            );
        }
        assert_eq!(history_boundary(1), Ok(1));
        assert!(notify::fsevent::current_event_id() > 0);
    }

    /// A failure recorded while history is replaying reaches the caller
    /// waiting on the boundary, and the marker behind it cannot overwrite it.
    #[test]
    fn a_terminal_during_replay_is_published_and_preserved() {
        let state = state();
        let control = Arc::new((Mutex::new(SubscriptionState::Synchronizing), Condvar::new()));

        let reported = ingest(&state, Err(notify::Error::generic("lost while replaying")))
            .expect("a delivery that recorded a terminal failure reports it");
        publish_control(&control, SubscriptionState::Terminal(reported.clone()));

        assert_eq!(
            wait_for_synchronization(&control, Duration::from_secs(3600)),
            Err(reported.clone())
        );
        publish_control(&control, SubscriptionState::Live);
        assert_eq!(
            *control.0.lock().unwrap(),
            SubscriptionState::Terminal(reported)
        );
    }

    #[test]
    fn a_delivery_that_records_nothing_terminal_reports_nothing() {
        let state = state();
        assert_eq!(
            ingest(
                &state,
                Ok(Event::new(EventKind::Modify(ModifyKind::Any))
                    .add_path("/vault/note.md".into()))
            ),
            None
        );
    }

    /// **The relevance rule the fault seam asks is ingest's own answer.** Every
    /// delivery below is put to both: [`folds_into_a_batch`] predicts, and then
    /// ingest itself runs over a state of its own and is asked whether anything
    /// moved. The two must agree on each of them.
    ///
    /// The forbidden shapes are both directions of drift. A rule answering yes
    /// where ingest discards spends an armed answer on a delivery no consumer
    /// ever hears about — which is what a directory created beside the vault
    /// root is, since coverage takes in the vault's own parent. A rule answering
    /// no where ingest folds in leaves the arm owed past the change a case
    /// arranged, and the case then waits for a transition nothing produces.
    #[test]
    fn the_relevance_rule_answers_what_ingest_does() {
        let deliveries: [(&str, Event); 8] = [
            (
                "a document in the vault",
                Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)))
                    .add_path("/vault/one.md".into()),
            ),
            (
                "the schema source in the vault",
                Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)))
                    .add_path("/vault/schema.yml".into()),
            ),
            (
                "a directory created beside the vault root",
                Event::new(EventKind::Create(CreateKind::Folder)).add_path("/data".into()),
            ),
            (
                "the vault root's own name, taken away",
                Event::new(EventKind::Remove(RemoveKind::Folder)).add_path("/vault".into()),
            ),
            (
                "an access under the vault",
                Event::new(EventKind::Access(AccessKind::Open(AccessMode::Read)))
                    .add_path("/vault/one.md".into()),
            ),
            (
                "a path under no watched edge at all",
                Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)))
                    .add_path("/elsewhere/one.md".into()),
            ),
            (
                "a backend reporting its path set lost",
                Event::new(EventKind::Other).set_flag(Flag::Rescan),
            ),
            ("a delivery naming no path", Event::new(EventKind::Other)),
        ];

        for (label, event) in deliveries {
            let state = state();
            let predicted = folds_into_a_batch(&state, &event);
            let moved = {
                ingest(&state, Ok(event.clone()));
                let state = state.lock().unwrap();
                state.pending.is_some() || state.terminal.is_some()
            };
            assert_eq!(
                predicted, moved,
                "{label}: the relevance rule and ingest disagree"
            );
        }
    }

    #[test]
    fn synchronization_expiry_is_terminal_and_a_late_live_signal_cannot_revive_it() {
        let control = Arc::new((Mutex::new(SubscriptionState::Synchronizing), Condvar::new()));

        assert_eq!(
            wait_for_synchronization(&control, Duration::ZERO),
            Err(WatchError::SynchronizationExpired)
        );
        publish_control(&control, SubscriptionState::Live);
        assert_eq!(
            *control.0.lock().unwrap(),
            SubscriptionState::Terminal(WatchError::SynchronizationExpired)
        );
    }

    /// **Expiry is the subscription's fact, not the waiting caller's.** A
    /// heal that runs past an expired boundary finishes with the failure.
    ///
    /// The forbidden shape is a successful [`Subscription::finish_heal`] here.
    /// A caller that dropped the error from [`Subscription::synchronize`]
    /// would otherwise take a clean batch out of the heal window and publish
    /// readiness on coverage that never proved itself.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn an_expired_boundary_is_terminal_for_the_batch_stream_too() {
        let scratch = Scratch::new("synchronization-expiry");
        let vault = scratch.path("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let schema = vault.join("schema.yml");
        std::fs::write(&schema, "version: 1\n").unwrap();
        let (subscription, _) = watch_polling(&vault, &schema, &[]).unwrap();
        // The heal window is where the hazard lives, and it is also what
        // holds the recorded failure still: the coalescer takes no terminal
        // while a heal is open, so `finish_heal` is the one place it surfaces.
        subscription.begin_heal();
        *subscription.control.0.lock().unwrap() = SubscriptionState::Synchronizing;

        assert_eq!(
            subscription.synchronize(Duration::ZERO),
            Err(WatchError::SynchronizationExpired)
        );

        assert_eq!(
            subscription.state.lock().unwrap().terminal,
            Some(WatchError::SynchronizationExpired)
        );
        assert_eq!(
            subscription.finish_heal(),
            Err(WatchError::SynchronizationExpired)
        );
    }

    /// The stream half of the same contract: with no heal window open, the
    /// recorded expiry reaches the batch receiver as its own refusal.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn an_expired_boundary_reaches_the_batch_stream_without_a_heal() {
        let scratch = Scratch::new("synchronization-expiry-stream");
        let vault = scratch.path("vault");
        std::fs::create_dir_all(&vault).unwrap();
        let schema = vault.join("schema.yml");
        std::fs::write(&schema, "version: 1\n").unwrap();
        let (subscription, _) = watch_polling(&vault, &schema, &[]).unwrap();
        *subscription.control.0.lock().unwrap() = SubscriptionState::Synchronizing;

        assert_eq!(
            subscription.synchronize(Duration::ZERO),
            Err(WatchError::SynchronizationExpired)
        );

        norn_testkit::wait::wait_until(
            "the batch stream to refuse with the recorded expiry",
            norn_testkit::wait::Budget::new(Duration::from_secs(5), Duration::from_secs(1)),
            || match subscription.try_recv() {
                Err(WatchError::SynchronizationExpired) => norn_testkit::wait::Observed::Met(()),
                other => norn_testkit::wait::Observed::Pending(format!("{other:?}")),
            },
        )
        .unwrap();
    }

    /// **A dangling symbolic link costs a polled vault nothing.** The vault
    /// walk never follows a link, so a link whose target is missing is one
    /// more entry in the tree. Polling that followed it would read the
    /// missing target as a backend error on every tick, and a backend error
    /// is terminal: a vault holding one broken link would never serve.
    ///
    /// The forbidden shape is a terminal subscription, read at an observed
    /// point: a document written after the watch is established is reported,
    /// so every tick that walked over the link ran before that report did.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_polled_vault_holding_a_dangling_link_stays_live_and_reports_changes() {
        let scratch = Scratch::new("polling-dangling-link");
        let vault = scratch.path("vault");
        std::fs::create_dir_all(vault.join("notes")).unwrap();
        let schema = vault.join("schema.yml");
        std::fs::write(&schema, "version: 1\n").unwrap();
        std::os::unix::fs::symlink(scratch.path("missing"), vault.join("notes/dangling")).unwrap();
        let (subscription, _) = watch_polling(&vault, &schema, &[]).unwrap();
        subscription.begin_heal();

        std::fs::write(vault.join("notes/after.md"), "after\n").unwrap();

        norn_testkit::wait::wait_until(
            "the polled vault to take up the document written after the watch",
            watch_budget(),
            || {
                let state = subscription.state.lock().expect("watch state poisoned");
                let taken = state.pending.as_ref().is_some_and(|pending| {
                    pending
                        .batch
                        .vault_roots()
                        .iter()
                        .any(|root| root.as_path() == Path::new("notes/after.md"))
                });
                match (&state.terminal, taken) {
                    (None, true) => norn_testkit::wait::Observed::Met(()),
                    (terminal, _) => {
                        norn_testkit::wait::Observed::Pending(format!("terminal: {terminal:?}"))
                    }
                }
            },
        )
        .unwrap();
        subscription
            .finish_heal()
            .expect("the heal window closes over live coverage");
        assert_eq!(subscription.state(), SubscriptionState::Live);
    }

    // -----------------------------------------------------------------------
    // The watcher fault seam, at the boundaries it is widened at
    // -----------------------------------------------------------------------

    /// A vault, its in-vault schema, and the file a fired arm records itself
    /// in.
    ///
    /// The record file sits in a directory of its own, outside every edge the
    /// coverage plan installs. Writing it is a filesystem change like any
    /// other, so a record file inside the vault — or directly inside the
    /// vault's parent, which is watched too — would put the seam's own writes
    /// into the batches a case is asserting over, and could be the very
    /// delivery a stream arm answers.
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn armed_tree(label: &str) -> (Scratch, PathBuf, PathBuf, PathBuf) {
        let scratch = Scratch::new(label);
        let vault = scratch.path("vault");
        let schema = vault.join("schema.yml");
        std::fs::write(&schema, "version: 1\n").expect("a schema source");
        let hits = scratch.directory("records").join("arm-hits");
        (scratch, vault, schema, hits)
    }

    /// Everything the arm recorded, in the order it fired.
    #[allow(clippy::disallowed_methods)] // Test observation of the arm's own record file.
    fn recorded(hits: &Path) -> String {
        std::fs::read_to_string(hits).unwrap_or_else(|error| {
            panic!("the arm recorded nothing in {}: {error}", hits.display())
        })
    }

    /// A watcher case's own wait: the poll interval is a quarter second, so
    /// what a case here waits for is several of them and not a machine-sized
    /// number.
    fn watch_budget() -> norn_testkit::wait::Budget {
        norn_testkit::wait::Budget::new(Duration::from_secs(15), Duration::from_millis(250))
    }

    /// **An armed install refuses establishment the way a platform refusal
    /// does.** No subscription is returned, and the refusal is the typed
    /// backend error a refused registration carries.
    #[test]
    fn an_armed_install_refuses_the_watch_and_records_the_boundary() {
        let (_scratch, vault, schema, hits) = armed_tree("watch-install-armed");

        let established = establish(
            &vault,
            &schema,
            &[],
            true,
            WatchFaults::recording_at(&[(Stage::Install, Answer::Refuses)], hits.clone()),
        );

        let Err(refusal) = established else {
            panic!("an armed registration handed back a subscription");
        };
        assert!(matches!(refusal, WatchError::Backend(_)), "{refusal:?}");
        assert_eq!(
            recorded(&hits),
            "seam=norn-fs/watch stage=install answer=refuses\n"
        );
    }

    /// **An armed barrier is a boundary that never arrives.** The subscription
    /// stays synchronizing, the wait for it ends in the typed expiry without
    /// the caller's authored deadline elapsing, and the expiry is the
    /// subscription's own fact rather than the waiting caller's.
    ///
    /// **The two halves of the arm are pinned separately.** Shortening the wait
    /// and withholding the publication are two answers, and a case that read
    /// only the expiry could not tell them apart: a wait of no length over a
    /// subscription whose boundary is merely *late* expires as well. So the
    /// still-synchronizing state is read against a control — an unarmed
    /// subscription over the same backend, waited to `Live` first — and only
    /// then is the armed subscription's own wait taken. A publication that
    /// stopped being withheld is a control that goes live and an armed watch
    /// that goes live beside it.
    ///
    /// **Both backends, because the publication has two homes.** Where
    /// registration is the boundary it is withheld at the registration call,
    /// and on the macOS native path it is withheld at the event-history marker;
    /// an arm that meant one thing on one path and nothing on the other is what
    /// running the pair rules out.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn an_armed_barrier_expires_without_consuming_the_authored_deadline() {
        for (label, poll) in BACKENDS {
            let (_scratch, vault, schema, hits) =
                armed_tree(&format!("watch-barrier-armed-{label}"));
            // One native backend at a time across the machine, and both
            // subscriptions below are this case's.
            let _lease = (!poll).then(|| {
                norn_testkit::isolation::Lease::hold_exclusive(
                    norn_testkit::isolation::REAL_WATCHER,
                    norn_testkit::isolation::acquisition_budget(watch_budget()),
                )
            });
            let (subscription, _) = establish(
                &vault,
                &schema,
                &[],
                poll,
                WatchFaults::recording_at(&[(Stage::Barrier, Answer::Expires)], hits.clone()),
            )
            .expect("coverage installs");

            // The control is a tree of its own, so nothing arranging it is a
            // change under an edge the armed subscription covers.
            let (_control_scratch, control_vault, control_schema, _) =
                armed_tree(&format!("watch-barrier-control-{label}"));
            let (control, _) = establish(
                &control_vault,
                &control_schema,
                &[],
                poll,
                WatchFaults::default(),
            )
            .expect("the control's coverage installs");
            control
                .synchronize(watch_budget().work())
                .expect("the backend's own synchronization boundary, with nothing armed");
            assert_eq!(
                subscription.state(),
                SubscriptionState::Synchronizing,
                "{label}: an armed barrier published the boundary it withholds, over a backend \
                 that had just published one for a watch with nothing armed"
            );
            drop(control);

            let authored = Duration::from_secs(3600);
            let began = Instant::now();
            assert_eq!(
                subscription.synchronize(authored),
                Err(WatchError::SynchronizationExpired),
                "{label}"
            );
            assert!(
                began.elapsed() < Duration::from_secs(1),
                "{label}: the wait spent the caller's authored deadline rather than reaching \
                 expiry"
            );
            assert_eq!(
                subscription.state(),
                SubscriptionState::Terminal(WatchError::SynchronizationExpired),
                "{label}"
            );

            norn_testkit::wait::wait_until(
                "the batch stream to refuse with the recorded expiry",
                watch_budget(),
                || match subscription.try_recv() {
                    Err(WatchError::SynchronizationExpired) => {
                        norn_testkit::wait::Observed::Met(())
                    }
                    other => norn_testkit::wait::Observed::Pending(format!("{other:?}")),
                },
            )
            .unwrap_or_else(|failure| panic!("{label}: {failure}"));
            assert_eq!(
                recorded(&hits),
                "seam=norn-fs/watch stage=barrier answer=expires\n",
                "{label}"
            );
        }
    }

    /// A subscription past its synchronization boundary, over `poll`'s
    /// backend, with whatever that backend needs held beside it.
    ///
    /// A native backend is one subscription to a service the machine runs once
    /// for everything on it, and that service answers a crowd by going silent
    /// rather than by going slow — so a case that installs one holds the
    /// workspace's real-watcher lease for as long as its subscription lives,
    /// and holds it exclusively, because these cases state what the backend
    /// itself publishes.
    /// Polling is this process's own thread and contends with nothing.
    ///
    /// Waiting for the boundary is the point rather than tidiness: the stream
    /// stage is stated over a live subscription, and its arm answers nothing
    /// until the backend has crossed the boundary its own establishment
    /// crosses — event-history replay on macOS, bulk registration elsewhere.
    fn established_past_the_boundary(
        vault: &Path,
        schema: &Path,
        poll: bool,
        faults: WatchFaults,
    ) -> (Subscription, Option<norn_testkit::isolation::Lease>) {
        let lease = (!poll).then(|| {
            norn_testkit::isolation::Lease::hold_exclusive(
                norn_testkit::isolation::REAL_WATCHER,
                norn_testkit::isolation::acquisition_budget(watch_budget()),
            )
        });
        let (subscription, _) =
            establish(vault, schema, &[], poll, faults).expect("coverage installs");
        subscription
            .synchronize(watch_budget().work())
            .expect("the backend's own synchronization boundary");
        (subscription, lease)
    }

    /// The change a heal window is deliberately opened across, so that the
    /// window closes on an observed delivery rather than on a guess.
    ///
    /// **A directory, because one write is not one delivery on every backend.**
    /// inotify reports creating a document, writing it and closing it
    /// separately, so a document here would leave reports still to come when
    /// the window closes on the first of them — and the next one past the
    /// window spends the arm every case in this family is about to state
    /// something over. Creating a directory is one report everywhere.
    const TAKEN_UP: &str = "taken-up";

    /// Take up the coverage the way a consumer does: open a heal window over
    /// it, make a change across it, wait for the window to take that change
    /// up, and close it again.
    ///
    /// **This is the other half of what makes a stream arm eligible.** A
    /// consumer heals the tree under the watch it just installed and takes
    /// everything the backend reported across that window back as the heal's
    /// own batch, so the first delivery it meets as a change is the one after
    /// the window closes. Nothing is read out of the heal here: what the cases
    /// below are about is what happens *after* it.
    ///
    /// **The observed delivery is what makes "after" a fact.** Establishment
    /// delivers too — a native backend replays event history into the handler
    /// — and a replayed delivery can arrive after the boundary the marker
    /// publishes, because fseventsd numbers an event when it processes it. A
    /// window closed without waiting for anything therefore closes at an
    /// unknown point in the backend's own sequence, and an establishment
    /// delivery landing just after it spends the arm every case below is about
    /// to state something over. Waiting for a change made *after* establishment
    /// to reach the handler puts the whole of establishment behind the window,
    /// because a backend delivers in order.
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn taken_up_by_a_heal(label: &str, subscription: &Subscription, vault: &Path, hits: &Path) {
        let already_reported = open_a_heal_window(subscription);
        std::fs::create_dir(vault.join(TAKEN_UP)).expect("a change the heal window is open across");
        wait_for_the_window_to_take_up(
            label,
            &subscription.state,
            hits,
            TAKEN_UP,
            &already_reported,
        );
        subscription
            .finish_heal()
            .expect("the heal window closes over live coverage");
    }

    /// Open a heal window, and hand back the rescans its accumulation already
    /// holds.
    ///
    /// **The reading is what tells a companion rescan from an earlier one.** A
    /// rescan says the backend lost the path set, so one that arrives with or
    /// after a change stands in place of the report that would have named it and
    /// ends the wait below. One that was already here stands in place of
    /// nothing — it belongs to something earlier, an establishment replay that
    /// dropped events among it — and closing the window on it leaves the
    /// change's own report still to come, past the window, with the arm owed and
    /// eligible. Read once, before the change is made, so the wait can require a
    /// rescan it did not already have.
    fn open_a_heal_window(subscription: &Subscription) -> BTreeSet<RescanScope> {
        subscription.begin_heal();
        let state = subscription.state.lock().expect("watch state poisoned");
        state
            .pending
            .as_ref()
            .map(|pending| pending.batch.rescans().clone())
            .unwrap_or_default()
    }

    /// Wait for the heal window a caller has open to take up a delivery naming
    /// `named`, or a rescan it did not open holding.
    ///
    /// **An open heal window is where a delivery is observable without a batch
    /// being emitted.** The coalescer parks while a heal is open and ingest
    /// keeps folding deliveries into the accumulation
    /// [`Subscription::finish_heal`] hands back, so what the backend has
    /// delivered so far is readable in the pending batch. That is what lets a
    /// case here order itself against the backend's own delivery instead of
    /// against elapsed time.
    ///
    /// **A rescan the window did not open holding ends the wait too.** A report
    /// that the path set is lost names no path and stands in place of the one
    /// that would have named this change, so the window has taken a delivery up
    /// either way. Waiting past it for a name that is not coming would end the
    /// case at its budget instead of at whatever it went on to assert about the
    /// accumulation. `already_reported` is what keeps that from admitting a
    /// rescan belonging to something earlier — see [`open_a_heal_window`].
    ///
    /// **A firing while the wait is open ends it at once.** Every caller is
    /// about to state something over an arm that is still owed, so a record in
    /// `hits` here is the answer that case was going to look for, given inside
    /// the window rather than after it. Read in the loop, because a wait that
    /// found out afterwards would spend its whole work bound first and report a
    /// spent arm as a host too slow to deliver — which is the one diagnosis this
    /// workspace has already ruled is not what a bound expiry means.
    #[allow(clippy::disallowed_methods)] // Test observation of the arm's own record file.
    fn wait_for_the_window_to_take_up(
        label: &str,
        state: &Mutex<State>,
        hits: &Path,
        named: &str,
        already_reported: &BTreeSet<RescanScope>,
    ) {
        norn_testkit::wait::wait_until(
            &format!("the open heal window to take up `{named}`"),
            watch_budget(),
            || {
                assert!(
                    std::fs::metadata(hits).is_err(),
                    "{label}: the arm answered a delivery the heal window was open across, so it \
                     was spent inside the window rather than past it: {}",
                    recorded(hits)
                );
                let state = state.lock().expect("watch state poisoned");
                let Some(pending) = state.pending.as_ref() else {
                    return norn_testkit::wait::Observed::Pending("nothing taken up".to_string());
                };
                let taken: Vec<String> = pending
                    .batch
                    .vault_roots()
                    .iter()
                    .map(|root| root.as_path().display().to_string())
                    .collect();
                let lost_the_path_set = pending
                    .batch
                    .rescans()
                    .difference(already_reported)
                    .next()
                    .is_some();
                if taken.iter().any(|root| root == named) || lost_the_path_set {
                    norn_testkit::wait::Observed::Met(())
                } else {
                    norn_testkit::wait::Observed::Pending(format!(
                        "{taken:?}, rescans {:?}",
                        pending.batch.rescans()
                    ))
                }
            },
        )
        .unwrap_or_else(|failure| panic!("{label}: {failure}"));
    }

    /// Wait for the arm to note that it met a delivery naming `named` while
    /// owed, and stood past it.
    ///
    /// The seam's note is the only observation of such a delivery there is: it
    /// reaches no batch, so nothing a subscription reports carries it. A case
    /// that needs one at the arm *before* the change it is really about waits
    /// here.
    ///
    /// **A firing while the wait is open ends it at once.** The arm holds one
    /// answer, so a record appearing in `hits` before the note does says the
    /// arm answered something — and on this path the only candidate is a
    /// delivery it was supposed to stand past. Read here rather than after the
    /// wait, because after the wait the whole budget has already been spent on
    /// a note that was never coming.
    #[allow(clippy::disallowed_methods)] // Test observation of the arm's own record and note files.
    fn wait_for_the_arm_to_stand_past(label: &str, hits: &Path, notes: &Path, named: &str) {
        norn_testkit::wait::wait_until(
            &format!("the arm to stand past a delivery naming `{named}`"),
            watch_budget(),
            || {
                assert!(
                    std::fs::metadata(hits).is_err(),
                    "{label}: the arm answered a delivery it stands past, so it was spent on a \
                     change no consumer ever hears about: {}",
                    recorded(hits)
                );
                let noted = std::fs::read_to_string(notes).unwrap_or_default();
                if noted.lines().any(|line| line.contains(named)) {
                    norn_testkit::wait::Observed::Met(())
                } else {
                    norn_testkit::wait::Observed::Pending(noted)
                }
            },
        )
        .unwrap_or_else(|failure| panic!("{label}: {failure}"));
    }

    /// Wait for a batch naming `named` among its vault roots, and hand back
    /// every batch seen on the way to it, in order.
    ///
    /// **This is how a case here bounds a negative.** "No batch ever reports
    /// this path" is a claim about the future, and elapsed time is not what
    /// ends it: a backend delivers in order, so a change made after the one
    /// under assertion, once its report has arrived, puts every earlier report
    /// in the batches already drained.
    fn batches_up_to(label: &str, subscription: &Subscription, named: &str) -> Vec<Batch> {
        let mut drained: Vec<Batch> = Vec::new();
        norn_testkit::wait::wait_until(
            &format!("a batch naming `{named}`, and every batch before it"),
            watch_budget(),
            || match subscription.try_recv() {
                Ok(Some(batch)) => {
                    let reached = batch
                        .vault_roots()
                        .iter()
                        .any(|root| root.as_path() == Path::new(named));
                    drained.push(batch);
                    if reached {
                        norn_testkit::wait::Observed::Met(())
                    } else {
                        norn_testkit::wait::Observed::Pending(format!("{drained:?}"))
                    }
                }
                other => norn_testkit::wait::Observed::Pending(format!("{other:?}")),
            },
        )
        .unwrap_or_else(|failure| panic!("{label}: {failure}"));
        drained
    }

    /// The two backends a stream case runs over, and what a failure calls each.
    const BACKENDS: [(&str, bool); 2] = [("polling", true), ("native", false)];

    /// **Establishing a watch, and healing under it, are not deliveries an
    /// armed stream answers.** The tree is written immediately before coverage
    /// is installed, which is what a native backend replays into the handler
    /// while it establishes itself, and a consumer's first heal window closes
    /// over whatever else arrived meanwhile. The arm is still owed after both:
    /// the subscription reaches its boundary, publishes `Live`, takes up a
    /// heal, and has recorded nothing.
    ///
    /// The forbidden shape is an arm answering there. It would refuse the
    /// attach — establishment failing, not a live subscription failing — while
    /// writing the same record a legitimate firing writes, so a case reading
    /// that record would pass over the wrong condition entirely.
    ///
    /// **The negative is read at an observed point in the backend's sequence.**
    /// The heal window closes on a delivery made after establishment and seen
    /// to arrive, so "nothing recorded" is read with the whole of establishment
    /// behind it rather than at whatever moment the case reached the assertion.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test observation of the arm's own record file.
    fn an_armed_stream_answers_nothing_while_the_backend_establishes_itself() {
        for (label, poll) in BACKENDS {
            let (_scratch, vault, schema, hits) =
                armed_tree(&format!("watch-stream-establishing-{label}"));
            let (subscription, _lease) = established_past_the_boundary(
                &vault,
                &schema,
                poll,
                WatchFaults::recording_at(&[(Stage::Stream, Answer::Fails)], hits.clone()),
            );

            assert_eq!(subscription.state(), SubscriptionState::Live, "{label}");
            taken_up_by_a_heal(label, &subscription, &vault, &hits);
            assert!(
                std::fs::metadata(&hits).is_err(),
                "{label}: the stream arm answered a delivery from before a consumer met one"
            );
        }
    }

    /// **A delivery the watcher folds into no batch never spends the arm.**
    /// Coverage over a vault takes in the vault's own parent, so a directory
    /// created beside the tree is delivered to the handler and then discarded
    /// by ingest: no batch carries it and no consumer hears about it. The arm
    /// stands past it and is spent on the change to the vault that follows.
    ///
    /// **The forbidden shape is read off what the batches name.** An arm spent
    /// on the sibling writes the same record a legitimate firing writes, so the
    /// record alone cannot tell the two apart — but the vault's own change
    /// would then go on to be reported by path, which is exactly what a
    /// displaced delivery is not. So the case reads both: the rescan arrives,
    /// and nothing ever names the place whose delivery the arm was supposed to
    /// stand in place of.
    ///
    /// **The change inside the vault is a directory rather than a document**,
    /// because the assertion is that nothing names it and one write is not one
    /// delivery on every backend: inotify reports creating a file, writing it
    /// and closing it separately, so a displaced create would leave the rest to
    /// name the path anyway. Creating a directory is one report everywhere.
    ///
    /// **The sibling is put at the arm before the vault is touched, and that is
    /// observed rather than waited out.** A delivery the watcher folds into no
    /// batch reaches no consumer, so the arm's own note of the deliveries it
    /// stood past is the only place it surfaces — and the ordering is the whole
    /// discriminator here. An arm spent on the vault's change because the
    /// sibling had not arrived yet passes this case while proving nothing.
    ///
    /// **The closing negative is bounded by a later change, not by a clock.** A
    /// backend delivers in order, so once the report of a change made after the
    /// vault's own change has arrived, every earlier report is in the batches
    /// already drained.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn an_armed_stream_answers_nothing_for_a_delivery_that_reaches_no_batch() {
        for (label, poll) in BACKENDS {
            let (scratch, vault, schema, hits) =
                armed_tree(&format!("watch-stream-discarded-{label}"));
            let notes = hits.with_file_name("stood-past");
            let (subscription, _lease) = established_past_the_boundary(
                &vault,
                &schema,
                poll,
                WatchFaults::recording_at(&[(Stage::Stream, Answer::Rescans)], hits.clone())
                    .noting_deliveries_stood_past(notes.clone()),
            );
            taken_up_by_a_heal(label, &subscription, &vault, &hits);

            std::fs::create_dir(scratch.path("beside-the-vault"))
                .expect("a directory beside the tree, under the parent edge");
            wait_for_the_arm_to_stand_past(label, &hits, &notes, "beside-the-vault");
            std::fs::create_dir(vault.join("inside")).expect("a real change under a real watch");

            let widened = norn_testkit::wait::wait_until(
                "a batch carrying the rescan the backend reports",
                watch_budget(),
                || match subscription.try_recv() {
                    Ok(Some(batch)) if !batch.rescans().is_empty() => {
                        norn_testkit::wait::Observed::Met(batch)
                    }
                    other => norn_testkit::wait::Observed::Pending(format!("{other:?}")),
                },
            )
            .unwrap_or_else(|failure| panic!("{label}: {failure}"));
            assert!(widened.vault_roots().is_empty(), "{label}");

            // The arm stood in place of the vault's own delivery, so nothing
            // reports that place by path. A batch that names it is an arm that
            // was spent on the sibling directory instead. The change below is
            // what says the stream has carried past the delivery in question:
            // it is reported by path, because the arm is spent.
            std::fs::write(vault.join("after.md"), b"after\n")
                .expect("a change after the arm was spent");
            for batch in batches_up_to(label, &subscription, "after.md") {
                assert!(
                    !batch
                        .vault_roots()
                        .iter()
                        .any(|root| root.as_path() == Path::new("inside")),
                    "{label}: the arm was spent on a delivery the watcher folds into no batch, so \
                     the vault's own change was reported by path"
                );
            }
            assert_eq!(
                recorded(&hits),
                "seam=norn-fs/watch stage=stream answer=rescans\n",
                "{label}"
            );
        }
    }

    /// **A relevant delivery inside the first heal window leaves the arm
    /// owed.** A consumer takes up coverage by healing under it, and what the
    /// backend reports across that window comes back as the heal's own batch —
    /// so the arm waits for the window to close and is spent on the first
    /// change the consumer meets afterwards.
    ///
    /// The forbidden shape is the arm answering inside the window. The heal
    /// absorbs whatever it answered with, and the case that armed it then waits
    /// for a transition that already happened where nobody was looking.
    ///
    /// **The window is closed on the delivery, not on a clock.** What makes the
    /// negative mean anything is that the change really did reach the handler
    /// while the window was open, and the accumulation the heal is about to
    /// hand back is where that is readable: a window closed before the delivery
    /// arrived would state the case over an empty window.
    ///
    /// **The change is a directory, for [`TAKEN_UP`]'s reason.** One write is
    /// not one delivery on every backend — inotify reports creating a document,
    /// writing it and closing it separately — so a document here would let the
    /// window close on the first of its reports with the rest still to come, and
    /// the next one past the window would spend the arm this case is about to
    /// say was never spent.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn an_armed_stream_answers_nothing_inside_the_first_heal_window() {
        for (label, poll) in BACKENDS {
            let (_scratch, vault, schema, hits) =
                armed_tree(&format!("watch-stream-healing-{label}"));
            let (subscription, _lease) = established_past_the_boundary(
                &vault,
                &schema,
                poll,
                WatchFaults::recording_at(&[(Stage::Stream, Answer::Rescans)], hits.clone()),
            );

            let already_reported = open_a_heal_window(&subscription);
            std::fs::create_dir(vault.join("healed"))
                .expect("a change the heal window is open across");
            wait_for_the_window_to_take_up(
                label,
                &subscription.state,
                &hits,
                "healed",
                &already_reported,
            );
            let observed = subscription
                .finish_heal()
                .expect("the heal window closes over live coverage");
            assert!(
                observed.rescans().is_empty(),
                "{label}: the arm answered inside the heal window, so the heal absorbed it: \
                 {observed:?}"
            );
            assert!(
                std::fs::metadata(&hits).is_err(),
                "{label}: the stream arm answered a delivery the heal window was open across"
            );

            // Past the window, the next change is the one the arm stands in
            // place of.
            std::fs::write(vault.join("one.md"), b"one\n")
                .expect("a real change under a real watch");
            norn_testkit::wait::wait_until(
                "a batch carrying the rescan the backend reports",
                watch_budget(),
                || match subscription.try_recv() {
                    Ok(Some(batch)) if !batch.rescans().is_empty() => {
                        norn_testkit::wait::Observed::Met(())
                    }
                    other => norn_testkit::wait::Observed::Pending(format!("{other:?}")),
                },
            )
            .unwrap_or_else(|failure| panic!("{label}: {failure}"));
            assert_eq!(
                recorded(&hits),
                "seam=norn-fs/watch stage=stream answer=rescans\n",
                "{label}"
            );
        }
    }

    /// **The first heal window stays open to the arm while its close waits out
    /// a suppression.** A delivery arriving during that wait belongs to the
    /// heal, so an arm that answered it would be absorbed by the heal instead
    /// of standing in place of a change the consumer meets.
    ///
    /// Suppression takes the own-write ledger's lock, so holding that lock
    /// pins the coalescer inside it and keeps the closing heal waiting.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_heal_waiting_out_a_suppression_leaves_the_stream_arm_owed() {
        let (_scratch, vault, schema, hits) = armed_tree("watch-stream-closing-heal");
        let (subscription, _lease) = established_past_the_boundary(
            &vault,
            &schema,
            true,
            WatchFaults::recording_at(&[(Stage::Stream, Answer::Rescans)], hits.clone()),
        );
        let ledger = subscription.state.lock().unwrap().ledger.clone();
        let suppression = ledger.lock().unwrap();
        reported(&subscription, "suppressing.md");
        norn_testkit::wait::wait_until(
            "the coalescer to take the batch up",
            watch_budget(),
            || {
                if subscription.state.lock().unwrap().closing {
                    norn_testkit::wait::Observed::Met(())
                } else {
                    norn_testkit::wait::Observed::pending("the coalescer is not suppressing")
                }
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));
        let already_reported = open_a_heal_window(&subscription);
        let state = subscription.state.clone();

        let (done, finished) = mpsc::channel();
        thread::spawn(move || {
            let healed = subscription.finish_heal();
            let _ = done.send((subscription, healed));
        });
        // The grace in which the closing heal reaches its wait. It decides only
        // how surely an arm made eligible before the wait is caught, never
        // whether a heal that keeps it ineligible passes.
        let early = finished.recv_timeout(watch_budget().probe());
        assert!(
            early.is_err(),
            "the heal closed while a batch was being suppressed"
        );
        std::fs::create_dir(vault.join(TAKEN_UP)).expect("a change during the closing heal");
        wait_for_the_window_to_take_up("polling", &state, &hits, TAKEN_UP, &already_reported);
        // Released before the heal is read: the heal waits on the coalescer
        // this lock pins.
        drop(suppression);
        let (_subscription, healed) = finished
            .recv_timeout(watch_budget().work())
            .expect("the heal to close once suppression finished");

        let healed = healed.unwrap();
        assert!(names(&healed, "suppressing.md"), "{healed:?}");
        assert!(names(&healed, TAKEN_UP), "{healed:?}");
        assert!(healed.rescans().is_empty(), "{healed:?}");
        assert!(
            std::fs::metadata(&hits).is_err(),
            "the stream arm answered a delivery the closing heal took: {}",
            recorded(&hits)
        );
    }

    /// **An armed stream failure is the last thing the subscription carries.**
    /// It stands in place of a delivery the backend really made, and what
    /// follows is what follows a backend that failed on its own: a terminal
    /// error, control state to match, and nothing that revives it.
    ///
    /// Both backends run it. The seam answers at one boundary for both, and
    /// the native one is where the eligibility rule earns its keep: a stream
    /// that replays event history at establishment delivers before the
    /// subscription is live, and those deliveries are not what this case is
    /// about.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn an_armed_stream_failure_displaces_a_real_delivery_and_ends_the_stream() {
        for (label, poll) in BACKENDS {
            let (_scratch, vault, schema, hits) =
                armed_tree(&format!("watch-stream-fails-{label}"));
            let (subscription, _lease) = established_past_the_boundary(
                &vault,
                &schema,
                poll,
                WatchFaults::recording_at(&[(Stage::Stream, Answer::Fails)], hits.clone()),
            );
            taken_up_by_a_heal(label, &subscription, &vault, &hits);

            std::fs::write(vault.join("one.md"), b"one\n")
                .expect("a real change under a real watch");

            let error = norn_testkit::wait::wait_until(
                "the armed failure to reach the batch stream",
                watch_budget(),
                || match subscription.try_recv() {
                    Err(error) => norn_testkit::wait::Observed::Met(error),
                    Ok(batch) => norn_testkit::wait::Observed::Pending(format!("{batch:?}")),
                },
            )
            .unwrap_or_else(|failure| panic!("{label}: {failure}"));
            assert!(
                matches!(error, WatchError::Backend(_)),
                "{label}: {error:?}"
            );
            assert!(
                matches!(
                    subscription.state(),
                    SubscriptionState::Terminal(WatchError::Backend(_))
                ),
                "{label}: {:?}",
                subscription.state()
            );

            // A terminal fact is the last one: a later change reports nothing,
            // and the stream keeps refusing.
            std::fs::write(vault.join("two.md"), b"two\n").expect("a change after the failure");
            assert!(subscription.try_recv().is_err(), "{label}");
            assert_eq!(
                recorded(&hits),
                "seam=norn-fs/watch stage=stream answer=fails\n",
                "{label}"
            );
        }
    }

    /// **An armed rescan is the report a backend makes when it lost the path
    /// set.** The batch carrying it names both coverage partitions and no path
    /// at all — which is what a backend that dropped events knows — coverage
    /// stays installed, and the arm is spent: the change after it is reported
    /// by path.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn an_armed_stream_rescan_widens_one_batch_and_leaves_coverage_installed() {
        for (label, poll) in BACKENDS {
            let (_scratch, vault, schema, hits) =
                armed_tree(&format!("watch-stream-rescans-{label}"));
            let (subscription, _lease) = established_past_the_boundary(
                &vault,
                &schema,
                poll,
                WatchFaults::recording_at(&[(Stage::Stream, Answer::Rescans)], hits.clone()),
            );
            taken_up_by_a_heal(label, &subscription, &vault, &hits);

            std::fs::write(vault.join("one.md"), b"one\n")
                .expect("a real change under a real watch");

            let widened = norn_testkit::wait::wait_until(
                "a batch carrying the rescan the backend reports",
                watch_budget(),
                || match subscription.try_recv() {
                    Ok(Some(batch)) if !batch.rescans().is_empty() => {
                        norn_testkit::wait::Observed::Met(batch)
                    }
                    other => norn_testkit::wait::Observed::Pending(format!("{other:?}")),
                },
            )
            .unwrap_or_else(|failure| panic!("{label}: {failure}"));
            assert_eq!(
                *widened.rescans(),
                BTreeSet::from([RescanScope::Vault, RescanScope::Schema]),
                "{label}: an overflow names no path, so every partition it covered is lost"
            );
            assert!(widened.vault_roots().is_empty(), "{label}");
            assert_eq!(subscription.state(), SubscriptionState::Live, "{label}");

            // One armed answer, one firing: the next change is the backend's
            // own report again, named by path.
            std::fs::write(vault.join("two.md"), b"two\n").expect("a change after the rescan");
            norn_testkit::wait::wait_until(
                "the change after the rescan, reported by path",
                watch_budget(),
                || match subscription.try_recv() {
                    Ok(Some(batch))
                        if batch
                            .vault_roots()
                            .iter()
                            .any(|root| root.as_path() == Path::new("two.md")) =>
                    {
                        norn_testkit::wait::Observed::Met(())
                    }
                    other => norn_testkit::wait::Observed::Pending(format!("{other:?}")),
                },
            )
            .unwrap_or_else(|failure| panic!("{label}: {failure}"));
            assert_eq!(
                recorded(&hits),
                "seam=norn-fs/watch stage=stream answer=rescans\n",
                "{label}"
            );
        }
    }

    /// **A settled batch names a case flip at the spelling the tree renders**,
    /// over whichever backend reported it.
    ///
    /// The forbidden shape is a batch naming the pre-rename spelling on a
    /// folding volume. The directory renders only the post-rename spelling, and
    /// both backends report enough for a batch to carry it, so a batch that
    /// hands back the dead spelling states a name no directory entry holds and
    /// leaves the tree reading that corrects it to the consumer.
    ///
    /// The two backends order the reports differently and this case is stated
    /// over both: a native stream reports a rename as the two spellings in the
    /// order they happened, and the poll backend diffs its own scan, so it
    /// reports the arrival of the new spelling before the disappearance of the
    /// old one. Neither order is the contract; the rendered spelling is.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_settled_batch_names_a_case_flip_at_the_spelling_the_tree_renders() {
        for (label, poll) in BACKENDS {
            let (_scratch, vault, schema, hits) = armed_tree(&format!("watch-case-flip-{label}"));
            std::fs::write(vault.join("flipping.md"), b"before\n").expect("the file to flip");
            let (subscription, _lease) =
                established_past_the_boundary(&vault, &schema, poll, WatchFaults::default());
            taken_up_by_a_heal(label, &subscription, &vault, &hits);
            let folding = subscription
                .state
                .lock()
                .unwrap()
                .normalizer
                .case_sensitivity()
                == CaseSensitivity::Insensitive;

            std::fs::rename(vault.join("flipping.md"), vault.join("FLIPPING.md"))
                .expect("a rename that only flips case");
            // A change after the rename, and one report of it on every backend.
            // It is what closes the fold: a backend delivers in order, so a
            // report naming this directory says every report the rename
            // produced is already in the fold — both spellings of a backend
            // that split it, in whichever order it split them.
            std::fs::create_dir(vault.join(PAST_THE_FLIP)).expect("a change after the rename");

            // The host folds the batches it drains in arrival order, so the
            // case reads what that fold produces rather than any one delivery.
            //
            // **The fold is held open past the whole rename.** A backend that
            // splits it reports the two spellings in either order, and the
            // answer this case pins is which spelling survives the fold — which
            // a fold closed at the first report of the pair cannot state. A fold
            // closed at the *rendered* spelling cannot either: on the polling
            // backend the arrival of the new name is reported before the
            // disappearance of the old one, so the retired spelling would still
            // be in flight, and the shape this case forbids would go unobserved.
            let mut settled = Batch::default();
            norn_testkit::wait::wait_until(
                &format!("a settled batch naming `{PAST_THE_FLIP}`, with the rename behind it"),
                watch_budget(),
                || {
                    while let Ok(Some(batch)) = subscription.try_recv() {
                        settled.merge(batch);
                    }
                    if names(&settled, PAST_THE_FLIP) {
                        norn_testkit::wait::Observed::Met(())
                    } else {
                        norn_testkit::wait::Observed::Pending(format!("{settled:?}"))
                    }
                },
            )
            .unwrap_or_else(|failure| panic!("{label}: {failure}"));
            assert!(
                names_the_rendered_spelling(&settled),
                "{label}: the fold carried past the rename and never named the spelling the tree \
                 renders: {settled:?}"
            );

            let named: Vec<_> = settled
                .vault_roots()
                .iter()
                .map(|root| root.as_path())
                .filter(|path| path.to_string_lossy().to_ascii_lowercase() == "flipping.md")
                .collect();
            if folding {
                // One identity, and it stands at the rendered spelling.
                assert_eq!(named, [Path::new("FLIPPING.md")], "{label}");
            } else {
                // Two identities on a case-sensitive volume, and the one the
                // tree still renders is among them.
                assert!(
                    named.contains(&Path::new("FLIPPING.md")),
                    "{label}: {named:?}"
                );
            }
        }
    }

    /// The change made after the case flip, whose report closes the fold the
    /// flip is read out of. A directory, because one write is not one delivery
    /// on every backend — the reason [`TAKEN_UP`] is one.
    const PAST_THE_FLIP: &str = "past-the-flip";

    /// Whether a folded batch names the flipped file at the spelling the tree
    /// renders after the rename.
    fn names_the_rendered_spelling(batch: &Batch) -> bool {
        names(batch, "FLIPPING.md")
    }

    /// Whether a folded batch names `path` among its vault roots.
    fn names(batch: &Batch, path: &str) -> bool {
        batch
            .vault_roots()
            .iter()
            .any(|root| root.as_path() == Path::new(path))
    }

    #[test]
    fn host_side_merge_unions_every_kind_of_uncertainty() {
        let normalizer = normalizer();
        let mut pending = Batch::default();
        pending
            .vault_roots
            .insert(normalizer.normalize(Path::new("one.md")).unwrap());
        let mut next = Batch::default();
        next.vault_roots
            .insert(normalizer.normalize(Path::new("two.md")).unwrap());
        next.schema_dirty = true;
        next.rescans.insert(RescanScope::Schema);

        pending.merge(next);

        assert_eq!(pending.vault_roots.len(), 2);
        assert!(pending.schema_dirty);
        assert_eq!(pending.rescans, BTreeSet::from([RescanScope::Schema]));
        assert!(!pending.is_empty());
        assert!(Batch::default().is_empty());
    }

    fn own_write_harness(label: &str) -> (Scratch, Arc<Mutex<Ledger>>, OwnWrites) {
        let scratch = Scratch::new(label);
        let root = scratch.path("vault");
        let normalizer = PathNormalizer::detect(&root).expect("a vault normalizer");
        let ledger = Arc::new(Mutex::new(Ledger::default()));
        let recorder = OwnWrites {
            ledger: Arc::downgrade(&ledger),
            root,
            normalizer,
        };
        (scratch, ledger, recorder)
    }

    /// A publication act that landed at `path`, holding `after`.
    fn act(path: &Path, after: AfterState) -> Act<'_> {
        Act { path, after }
    }

    #[allow(clippy::disallowed_methods)] // Test observation of the file arranged by Scratch.
    fn observed(path: &Path) -> PostState {
        let bytes = std::fs::read(path).expect("test bytes");
        let metadata = std::fs::metadata(path).expect("test metadata");
        post_state(ContentHash::of(&bytes), bytes.len() as u64, &metadata)
    }

    fn dirty(recorder: &OwnWrites, paths: &[&str]) -> Batch {
        Batch {
            vault_roots: paths
                .iter()
                .map(|path| recorder.normalizer.normalize(Path::new(path)).unwrap())
                .collect(),
            ..Batch::default()
        }
    }

    #[test]
    fn synthetic_events_form_an_ordered_dirty_set_and_mark_schema() {
        let state = state();
        ingest(
            &state,
            Ok(Event::new(EventKind::Modify(ModifyKind::Any))
                .add_path("/vault/z.md".into())
                .add_path("/vault/a.md".into())
                .add_path("/vault/schema.yml".into())),
        );
        let mut locked = state.lock().unwrap();
        let batch = &locked.pending.as_mut().unwrap().batch;
        let paths: Vec<_> = batch.vault_roots.iter().map(|p| p.as_path()).collect();
        assert_eq!(
            paths,
            [
                Path::new("a.md"),
                Path::new("schema.yml"),
                Path::new("z.md")
            ]
        );
        assert!(batch.schema_dirty);
    }

    /// **A fold-equal re-ingest keeps the spelling the tree renders.**
    ///
    /// On a folding vault a rename that only flips case names one identity
    /// twice, and the dirty set compares identities. The spelling is what a
    /// consumer derives at, so the set has to hand back the one the directory
    /// renders after the rename rather than the one it rendered before — and
    /// that holds wherever the flipped component sits, because the identity a
    /// dirty root carries covers the whole path and not just its last name.
    ///
    /// **The rows are the report orders the backends actually produce**, and
    /// the answer is the same across all of them: arrival order is not the
    /// contract. A native stream reports the two halves of a rename in the
    /// order they happened; the poll backend diffs its own scan and reports the
    /// new spelling's arrival before the old one's disappearance; and a backend
    /// that distinguishes the halves labels them rather than ordering them. The
    /// rule that reads all three is that a retired name never displaces a live
    /// one.
    ///
    /// One root stands per identity in every row: a re-spelling is not a second
    /// place to walk.
    #[test]
    fn a_fold_equal_re_ingest_keeps_the_spelling_the_tree_renders() {
        let flipped = EventKind::Modify(ModifyKind::Name(RenameMode::Any));
        let renamed_to = EventKind::Modify(ModifyKind::Name(RenameMode::To));
        let renamed_from = EventKind::Modify(ModifyKind::Name(RenameMode::From));
        let created = EventKind::Create(CreateKind::File);
        let removed = EventKind::Remove(RemoveKind::File);
        for (label, reports, kept) in [
            (
                "a file's own name, in the order the rename happened",
                vec![
                    (flipped, "/vault/notes/flipping.md"),
                    (flipped, "/vault/notes/FLIPPING.md"),
                ],
                "notes/FLIPPING.md",
            ),
            (
                "a directory above the file",
                vec![
                    (flipped, "/vault/notes/one.md"),
                    (flipped, "/vault/NOTES/one.md"),
                ],
                "NOTES/one.md",
            ),
            (
                "a directory's own name",
                vec![(flipped, "/vault/notes"), (flipped, "/vault/NOTES")],
                "NOTES",
            ),
            (
                "a scan diff, which reports the arrival before the disappearance",
                vec![
                    (created, "/vault/notes/FLIPPING.md"),
                    (removed, "/vault/notes/flipping.md"),
                ],
                "notes/FLIPPING.md",
            ),
            (
                "the two halves of a rename, labelled rather than ordered",
                vec![
                    (renamed_to, "/vault/notes/FLIPPING.md"),
                    (renamed_from, "/vault/notes/flipping.md"),
                ],
                "notes/FLIPPING.md",
            ),
            (
                "a delete and a differently-cased create in its place",
                vec![
                    (removed, "/vault/notes/flipping.md"),
                    (created, "/vault/notes/FLIPPING.md"),
                ],
                "notes/FLIPPING.md",
            ),
            (
                "a removal alone, which is the only name reported",
                vec![(removed, "/vault/notes/flipping.md")],
                "notes/flipping.md",
            ),
        ] {
            let state = state_with_in_vault_schema(CaseSensitivity::Insensitive, "schema.yml");
            for (kind, path) in reports {
                ingest(&state, Ok(Event::new(kind).add_path(path.into())));
            }
            let mut locked = state.lock().unwrap();
            let batch = &locked.pending.as_mut().unwrap().batch;
            let paths: Vec<_> = batch.vault_roots.iter().map(|p| p.as_path()).collect();
            assert_eq!(paths, [Path::new(kept)], "{label}");
        }
    }

    /// **Two spellings are two roots where the volume says they are two
    /// places.** The fold that makes a re-spelling one identity is the vault's
    /// own case behavior, so on a case-sensitive volume the same pair of
    /// reports names two dirty roots and neither displaces the other.
    #[test]
    fn a_case_sensitive_vault_reports_both_spellings_as_their_own_roots() {
        let state = state_with_in_vault_schema(CaseSensitivity::Sensitive, "schema.yml");
        for path in ["/vault/notes/flipping.md", "/vault/notes/FLIPPING.md"] {
            ingest(
                &state,
                Ok(
                    Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Any)))
                        .add_path(path.into()),
                ),
            );
        }
        let mut locked = state.lock().unwrap();
        let batch = &locked.pending.as_mut().unwrap().batch;
        let paths: Vec<_> = batch.vault_roots.iter().map(|p| p.as_path()).collect();
        assert_eq!(
            paths,
            [
                Path::new("notes/FLIPPING.md"),
                Path::new("notes/flipping.md")
            ]
        );
    }

    /// **A directory root subsumes the roots it covers, in either arrival
    /// order.**
    ///
    /// A directory case rename reports the directory alone, so a descendant
    /// that is separately dirty in the same window arrives spelled through the
    /// name the directory rendered before the rename. Keeping both would hand a
    /// consumer one identity at two names and let the stale one derive last;
    /// the covering root carries the name the directory renders now, and it is
    /// the only root the set keeps.
    ///
    /// **Arrival order is not the contract.** A backend reports the directory
    /// before the file under it or after it depending on what the change was
    /// and which backend saw it, and both rows below settle at the same root
    /// set.
    ///
    /// The shapes are the two a covered root can have — a file under the
    /// renamed directory, and a directory under it with its own descendant —
    /// because coverage is whole components rather than a spelling prefix, and
    /// the sibling in every row is what says so: `folderish` opens with the
    /// renamed directory's characters and is nobody's descendant.
    ///
    /// **`folder-old` is the sibling the reading order has to survive.** Its
    /// first differing byte sorts below the separator, so on the comparison key
    /// alone it lands *between* the directory and what the directory covers,
    /// and a single pass would meet a covered root with the cover already
    /// behind it. The separator the order carries is what nests them, and these
    /// rows are what say so.
    #[test]
    fn a_covering_directory_root_subsumes_what_it_covers_in_either_arrival_order() {
        let flipped = EventKind::Modify(ModifyKind::Name(RenameMode::Any));
        for (label, reports, kept) in [
            (
                "a file under the renamed directory, the directory first",
                vec!["/vault/FOLDER", "/vault/folder/note.md", "/vault/folderish"],
                vec!["FOLDER", "folderish"],
            ),
            (
                "a file under the renamed directory, the file first",
                vec!["/vault/folder/note.md", "/vault/folderish", "/vault/FOLDER"],
                vec!["FOLDER", "folderish"],
            ),
            (
                "a nested directory under the renamed directory, the top first",
                vec![
                    "/vault/FOLDER",
                    "/vault/folder/inner",
                    "/vault/folder/inner/note.md",
                    "/vault/folderish",
                ],
                vec!["FOLDER", "folderish"],
            ),
            (
                "a nested directory under the renamed directory, the deepest first",
                vec![
                    "/vault/folder/inner/note.md",
                    "/vault/folder/inner",
                    "/vault/folderish",
                    "/vault/FOLDER",
                ],
                vec!["FOLDER", "folderish"],
            ),
            (
                "a nested directory that is covered before its own top arrives",
                vec![
                    "/vault/folder/inner/note.md",
                    "/vault/folder/inner",
                    "/vault/folderish",
                ],
                vec!["folder/inner", "folderish"],
            ),
            (
                "a sibling sorting between the directory and what it covers",
                vec![
                    "/vault/FOLDER",
                    "/vault/folder/note.md",
                    "/vault/folder-old",
                ],
                vec!["FOLDER", "folder-old"],
            ),
            (
                "that sibling reported between the two it sorts between",
                vec![
                    "/vault/folder/note.md",
                    "/vault/folder-old",
                    "/vault/FOLDER",
                ],
                vec!["FOLDER", "folder-old"],
            ),
            (
                "a nested directory behind a sibling sorting between them",
                vec![
                    "/vault/FOLDER",
                    "/vault/folder-old",
                    "/vault/folder/inner",
                    "/vault/folder/inner/note.md",
                ],
                vec!["FOLDER", "folder-old"],
            ),
        ] {
            let state = state_with_in_vault_schema(CaseSensitivity::Insensitive, "schema.yml");
            for path in reports {
                ingest(&state, Ok(Event::new(flipped).add_path(path.into())));
            }
            let batch = settled(&state);
            let paths: Vec<_> = batch.vault_roots.iter().map(|p| p.as_path()).collect();
            let expected: Vec<_> = kept.iter().map(Path::new).collect();
            assert_eq!(paths, expected, "{label}");
        }
    }

    /// **A covering root carries the name its last live report spelled.**
    ///
    /// This is the bound on the spelling subsumption keeps, stated over the
    /// shape that reaches it. A backend which cannot say which half of a rename
    /// a path was reports both halves as paths that stand, and the set reads
    /// them the only way a set of reports can be read: a name a report calls
    /// live is live, so the last of them is the one the root carries. Where
    /// that last one is the half the rename moved away from, the covering root
    /// carries a spelling the tree no longer renders, and the descendant it
    /// subsumes was the one root naming the identity at a spelling the tree
    /// does render.
    ///
    /// Nothing in a batch tells that apart from the same rename the other way
    /// round: two roots, one covering the other, disagreeing about how their
    /// shared ancestor is spelled, and no report saying which of the two names
    /// a directory entry holds. What resolves it is a reading of the tree, and
    /// a batch is a reading of reports.
    ///
    /// Neither shipped backend reports the shape, and a consumer that reaches
    /// the root through `Vault::reach` reads it at the spelling the tree lists,
    /// whichever one the root carries; the `Batch::vault_roots` contract states
    /// both.
    #[test]
    fn a_covering_root_carries_the_name_its_last_live_report_spelled() {
        let state = state_with_in_vault_schema(CaseSensitivity::Insensitive, "schema.yml");
        for (kind, path) in [
            (EventKind::Modify(ModifyKind::Any), "/vault/FOLDER/note.md"),
            (
                EventKind::Modify(ModifyKind::Name(RenameMode::Any)),
                "/vault/folder",
            ),
        ] {
            ingest(&state, Ok(Event::new(kind).add_path(path.into())));
        }
        let batch = settled(&state);
        let paths: Vec<_> = batch.vault_roots.iter().map(|p| p.as_path()).collect();
        assert_eq!(paths, [Path::new("folder")]);
    }

    /// **A root that is gone covers what also died.** A removal names one path
    /// and answers for everything under it, so a covering root reported gone
    /// subsumes a descendant reported gone: the consumer reads one absence over
    /// the whole range rather than a list of the names inside it.
    ///
    /// The spelling rule is untouched by this — a retired report still fills
    /// only an identity nothing has spelled — so the row below is the covering
    /// root at the one spelling reported for it.
    #[test]
    fn a_retired_covering_root_subsumes_what_also_died() {
        let removed = EventKind::Remove(RemoveKind::Any);
        for (label, reports) in [
            (
                "the directory's removal reported first",
                vec!["/vault/folder", "/vault/folder/note.md"],
            ),
            (
                "the entry inside it reported first",
                vec!["/vault/folder/note.md", "/vault/folder"],
            ),
        ] {
            let state = state_with_in_vault_schema(CaseSensitivity::Insensitive, "schema.yml");
            for path in reports {
                ingest(&state, Ok(Event::new(removed).add_path(path.into())));
            }
            let batch = settled(&state);
            let paths: Vec<_> = batch.vault_roots.iter().map(|p| p.as_path()).collect();
            assert_eq!(paths, [Path::new("folder")], "{label}");
        }
    }

    /// **A root nothing has spelled live does not subsume a path that stands.**
    ///
    /// A backend can report the death of a directory's old name without ever
    /// reporting the new one — the halves of a rename are split, and only one
    /// half reaches the watcher — while a change under the directory arrives
    /// spelled through the name it now renders. The retired root is then the
    /// only spelling of that identity the batch holds, and it is the one that
    /// died: a consumer deriving from it alone would walk at a name no
    /// directory entry renders and store every row under it that way.
    ///
    /// So the descendant is kept beside it. Its report is the later evidence
    /// about the live name, and its own leg is what carries the identity to the
    /// spelling the tree renders.
    #[test]
    fn a_retired_covering_root_does_not_subsume_a_path_reported_to_stand() {
        let removed = EventKind::Remove(RemoveKind::Folder);
        let changed = EventKind::Modify(ModifyKind::Any);
        for (label, reports) in [
            (
                "the directory's death reported first",
                vec![
                    (removed, "/vault/folder"),
                    (changed, "/vault/FOLDER/note.md"),
                ],
            ),
            (
                "the change under it reported first",
                vec![
                    (changed, "/vault/FOLDER/note.md"),
                    (removed, "/vault/folder"),
                ],
            ),
        ] {
            let state = state_with_in_vault_schema(CaseSensitivity::Insensitive, "schema.yml");
            for (kind, path) in reports {
                ingest(&state, Ok(Event::new(kind).add_path(path.into())));
            }
            let batch = settled(&state);
            let paths: Vec<_> = batch.vault_roots.iter().map(|p| p.as_path()).collect();
            assert_eq!(
                paths,
                [Path::new("folder"), Path::new("FOLDER/note.md")],
                "{label}"
            );
        }
    }

    /// **A second name reported live takes the covering root back.** A retired
    /// root covers nothing that stands, and a live report at a name for that
    /// identity other than the one which died is what makes it a covering root
    /// again — so the descendant that stood beside it goes, and the identity is
    /// left reachable through the one name the tree renders.
    ///
    /// **A live report at the dead name itself takes nothing back**, which is
    /// the second row. Two reports then disagree about that very spelling, and
    /// the set reads neither as later than the other; keeping the descendant is
    /// the reading that loses no fact, because a covering root subsuming on the
    /// strength of a name something said is gone would leave the identity
    /// reachable only through it. A delete and a recreate at one spelling
    /// inside one window is the shape.
    #[test]
    fn a_covering_root_reported_live_after_its_death_subsumes_again() {
        for (label, reports, kept) in [
            (
                "a second name reported live",
                vec![
                    (EventKind::Remove(RemoveKind::Folder), "/vault/folder"),
                    (EventKind::Modify(ModifyKind::Any), "/vault/FOLDER/note.md"),
                    (EventKind::Create(CreateKind::Folder), "/vault/FOLDER"),
                ],
                vec!["FOLDER"],
            ),
            (
                "the dead name reported live again",
                vec![
                    (EventKind::Remove(RemoveKind::Folder), "/vault/folder"),
                    (EventKind::Modify(ModifyKind::Any), "/vault/FOLDER/note.md"),
                    (EventKind::Create(CreateKind::Folder), "/vault/folder"),
                ],
                vec!["folder", "FOLDER/note.md"],
            ),
        ] {
            let state = state_with_in_vault_schema(CaseSensitivity::Insensitive, "schema.yml");
            for (kind, path) in reports {
                ingest(&state, Ok(Event::new(kind).add_path(path.into())));
            }
            let batch = settled(&state);
            let paths: Vec<_> = batch.vault_roots.iter().map(|p| p.as_path()).collect();
            let expected: Vec<_> = kept.iter().map(Path::new).collect();
            assert_eq!(paths, expected, "{label}");
        }
    }

    /// **A death reaches a root a covering one already answers for.** A
    /// directory and something inside it can both be renamed away in one
    /// window, and the report for the inner one arrives where the outer root
    /// already covers its whole range. Nothing more is owed at that path — but
    /// whether the name it carries is dead is still news, because a later
    /// report that something under *it* stands is the only root that will name
    /// that identity at a name the tree renders.
    ///
    /// The forbidden shape is that later report being subsumed by a root whose
    /// death arrived while a cover was standing over it.
    #[test]
    fn a_death_under_a_covering_root_still_retires_the_name_it_spells() {
        let state = state_with_in_vault_schema(CaseSensitivity::Insensitive, "schema.yml");
        for (kind, path) in [
            (EventKind::Modify(ModifyKind::Any), "/vault/a/b"),
            (
                EventKind::Modify(ModifyKind::Name(RenameMode::From)),
                "/vault/a",
            ),
            (
                EventKind::Modify(ModifyKind::Name(RenameMode::From)),
                "/vault/a/b",
            ),
            (EventKind::Modify(ModifyKind::Any), "/vault/A/B/note.md"),
        ] {
            ingest(&state, Ok(Event::new(kind).add_path(path.into())));
        }
        let batch = settled(&state);
        let paths: Vec<_> = batch.vault_roots.iter().map(|p| p.as_path()).collect();
        assert_eq!(
            paths,
            [Path::new("a"), Path::new("A/B/note.md")],
            "the one root naming the identity at a rendered spelling was dropped"
        );
    }

    /// **A covering root's death reaches the batch however late it lands.**
    ///
    /// Coverage is the closed batch's answer, so the reports behind it may
    /// arrive in any order: the directory reported live, a change under its new
    /// name, and the death of the old name can reach the watcher in any of the
    /// six orders, and the batch a delivery carries is the same one. A decision
    /// taken as each report landed would be a decision taken on part of them —
    /// and the drop it made could not be taken back.
    #[test]
    fn a_covering_roots_death_reaches_the_batch_however_late_it_lands() {
        let reports = [
            (EventKind::Modify(ModifyKind::Any), "/vault/folder"),
            (EventKind::Modify(ModifyKind::Any), "/vault/FOLDER/note.md"),
            (
                EventKind::Modify(ModifyKind::Name(RenameMode::From)),
                "/vault/folder",
            ),
        ];
        for order in [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ] {
            let state = state_with_in_vault_schema(CaseSensitivity::Insensitive, "schema.yml");
            for index in order {
                let (kind, path) = reports[index];
                ingest(&state, Ok(Event::new(kind).add_path(path.into())));
            }
            let batch = settled(&state);
            let paths: Vec<_> = batch.vault_roots.iter().map(|p| p.as_path()).collect();
            assert_eq!(
                paths,
                [Path::new("folder"), Path::new("FOLDER/note.md")],
                "reports arriving as {order:?}"
            );
        }
    }

    /// **Coverage is the vault's own case behavior.** Where two spellings are
    /// two places, a differently-cased ancestor covers nothing: the descendant
    /// is under a directory the volume says is not the one that was reported,
    /// and it keeps its own root.
    #[test]
    fn a_case_sensitive_vault_keeps_a_descendant_a_flipped_ancestor_does_not_cover() {
        let state = state_with_in_vault_schema(CaseSensitivity::Sensitive, "schema.yml");
        for path in ["/vault/FOLDER", "/vault/folder/note.md"] {
            ingest(
                &state,
                Ok(
                    Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Any)))
                        .add_path(path.into()),
                ),
            );
        }
        let batch = settled(&state);
        let paths: Vec<_> = batch.vault_roots.iter().map(|p| p.as_path()).collect();
        assert_eq!(paths, [Path::new("FOLDER"), Path::new("folder/note.md")]);
    }

    /// **A covering root carries no schema fact away with it.** The schema's
    /// own path is a dirty root as well as the subject of the schema flag, and
    /// a directory above it covers the root without covering the flag: the
    /// invalidation the batch carries about the schema is a field of its own.
    #[test]
    fn a_covering_directory_root_does_not_swallow_the_schema_fact() {
        let state = state_with_in_vault_schema(CaseSensitivity::Insensitive, "config/schema.yml");
        for path in ["/vault/config/schema.yml", "/vault/config"] {
            ingest(
                &state,
                Ok(Event::new(EventKind::Modify(ModifyKind::Any)).add_path(path.into())),
            );
        }
        let batch = settled(&state);
        let paths: Vec<_> = batch.vault_roots.iter().map(|p| p.as_path()).collect();
        assert_eq!(paths, [Path::new("config")]);
        assert!(batch.schema_dirty);
    }

    /// **A fold subsumes across the batches it folds.** A host draining a slow
    /// subscription merges what it takes, and coverage is decided over the
    /// folded set rather than inside each batch: the directory root one batch
    /// carries takes the descendant another batch carried, and a descendant
    /// arriving after a covering root is not recorded.
    #[test]
    fn a_host_side_merge_subsumes_across_the_batches_it_folds() {
        let normalizer = PathNormalizer::for_sensitivity(CaseSensitivity::Insensitive);
        let path = |spelling| normalizer.normalize(Path::new(spelling)).unwrap();
        for order in [["folder/note.md", "FOLDER"], ["FOLDER", "folder/note.md"]] {
            let mut folded = Batch::default();
            for spelling in order {
                folded.merge(Batch::vault_change(path(spelling)));
            }
            let paths: Vec<_> = folded.vault_roots.iter().map(|p| p.as_path()).collect();
            assert_eq!(paths, [Path::new("FOLDER")], "merged as {order:?}");
        }
    }

    /// **A fold carries retirement across.** A host folds every batch it drains
    /// into one before anything reads it, so a rule the fold forgets is a rule
    /// no delivery obeys. A batch settled as a dead directory spelling beside a
    /// live descendant folds into a batch holding both — and the dead spelling
    /// does not become a covering root on the way through.
    #[test]
    fn a_host_side_fold_carries_retirement_across() {
        let normalizer = PathNormalizer::for_sensitivity(CaseSensitivity::Insensitive);
        let path = |spelling| normalizer.normalize(Path::new(spelling)).unwrap();
        let settled = |roots: [Batch; 2]| {
            let [first, second] = roots;
            let mut batch = first;
            batch.merge(second);
            batch
        };
        for (label, delivered) in [
            (
                "one batch carrying both",
                vec![settled([
                    Batch::vault_removal(path("folder")),
                    Batch::vault_change(path("FOLDER/note.md")),
                ])],
            ),
            (
                "the death and the change in two batches",
                vec![
                    Batch::vault_removal(path("folder")),
                    Batch::vault_change(path("FOLDER/note.md")),
                ],
            ),
            (
                "the change delivered before the death",
                vec![
                    Batch::vault_change(path("FOLDER/note.md")),
                    Batch::vault_removal(path("folder")),
                ],
            ),
        ] {
            let mut folded = Batch::default();
            for batch in delivered {
                folded.merge(batch);
            }
            let paths: Vec<_> = folded.vault_roots.iter().map(|p| p.as_path()).collect();
            assert_eq!(
                paths,
                [Path::new("folder"), Path::new("FOLDER/note.md")],
                "{label}"
            );
        }
    }

    /// **Two batches carrying one root at different standings are not the
    /// same batch.** What a root speaks for turns on whether the name it
    /// carries was reported gone, so equality that read the roots alone would
    /// call these two the same while folding one further batch into each
    /// settles a different set — and every `assert_eq!` over a delivered batch
    /// would be blind to the distinction that decides subsumption.
    #[test]
    fn a_batchs_identity_carries_which_of_its_roots_are_dead_names() {
        let normalizer = PathNormalizer::for_sensitivity(CaseSensitivity::Insensitive);
        let path = |spelling| normalizer.normalize(Path::new(spelling)).unwrap();
        assert_ne!(
            Batch::vault_change(path("folder")),
            Batch::vault_removal(path("folder"))
        );

        let folded = |cover: Batch| {
            let mut batch = cover;
            batch.merge(Batch::vault_change(path("FOLDER/note.md")));
            batch
                .vault_roots
                .iter()
                .map(|root| root.as_path().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            folded(Batch::vault_change(path("folder"))),
            [Path::new("folder")]
        );
        assert_eq!(
            folded(Batch::vault_removal(path("folder"))),
            [Path::new("folder"), Path::new("FOLDER/note.md")]
        );
    }

    /// **A death of the name a fold is carrying retires it.** A batch can name
    /// a directory live and a later batch report that same name gone, and the
    /// fold that took the first one has no reason left to let it speak for what
    /// is under it. The live descendant delivered beside the death is what
    /// carries the identity to a name the tree renders.
    ///
    /// The row below is the pair the host really folds: one delivery names the
    /// directory, the next names its death and a change under its new name.
    #[test]
    fn a_fold_retires_a_standing_root_whose_own_name_is_reported_gone() {
        let normalizer = PathNormalizer::for_sensitivity(CaseSensitivity::Insensitive);
        let path = |spelling| normalizer.normalize(Path::new(spelling)).unwrap();
        let mut later = Batch::vault_removal(path("folder"));
        later.merge(Batch::vault_change(path("FOLDER/note.md")));

        let mut folded = Batch::vault_change(path("folder"));
        folded.merge(later);

        let paths: Vec<_> = folded.vault_roots.iter().map(|p| p.as_path()).collect();
        assert_eq!(paths, [Path::new("folder"), Path::new("FOLDER/note.md")]);
    }

    /// **A death of a name the fold is not carrying retires nothing.** The poll
    /// backend diffs its own scan and reports a case flip as the new name
    /// arriving before the old one disappears, so the death that follows names
    /// the spelling the rename moved away from. The set is carrying the other
    /// one, which is the name the tree renders — and it still speaks for
    /// everything under it.
    #[test]
    fn a_fold_keeps_a_covering_root_whose_other_name_is_reported_gone() {
        let normalizer = PathNormalizer::for_sensitivity(CaseSensitivity::Insensitive);
        let path = |spelling| normalizer.normalize(Path::new(spelling)).unwrap();
        let mut folded = Batch::vault_change(path("FOLDER"));
        folded.merge(Batch::vault_removal(path("folder")));
        folded.merge(Batch::vault_change(path("folder/note.md")));

        let paths: Vec<_> = folded.vault_roots.iter().map(|p| p.as_path()).collect();
        assert_eq!(paths, [Path::new("FOLDER")]);
    }

    /// **A fold keeps a live spelling over a dead one.** A batch naming an
    /// identity only by the name that died is later than the one naming it
    /// live, and later is not what decides a spelling: a report that a path is
    /// gone says which name died, never which one lives.
    #[test]
    fn a_host_side_fold_keeps_the_live_spelling_over_a_later_dead_one() {
        let normalizer = PathNormalizer::for_sensitivity(CaseSensitivity::Insensitive);
        let path = |spelling| normalizer.normalize(Path::new(spelling)).unwrap();
        let mut folded = Batch::vault_change(path("NOTE.md"));
        folded.merge(Batch::vault_removal(path("note.md")));

        let paths: Vec<_> = folded.vault_roots.iter().map(|p| p.as_path()).collect();
        assert_eq!(paths, [Path::new("NOTE.md")]);
    }

    /// **A merge takes the later batch's spelling.** A settled batch keeps one
    /// spelling per identity and not the reports behind it, so the fold has
    /// nothing finer to read than which batch came later — and a host folds
    /// batches in the order the vault produced them.
    #[test]
    fn a_host_side_merge_keeps_the_later_batch_spelling() {
        let normalizer = PathNormalizer::for_sensitivity(CaseSensitivity::Insensitive);
        let mut pending =
            Batch::vault_change(normalizer.normalize(Path::new("flipping.md")).unwrap());
        pending.merge(Batch::vault_change(
            normalizer.normalize(Path::new("FLIPPING.md")).unwrap(),
        ));

        let paths: Vec<_> = pending.vault_roots.iter().map(|p| p.as_path()).collect();
        assert_eq!(paths, [Path::new("FLIPPING.md")]);
    }

    /// **An event above a nested in-vault schema reaches it.** A schema below
    /// the vault root has directories between the two, and an event at one of
    /// them can put a different file behind the schema's name without naming
    /// the file. Which spellings of that directory reach the schema is the
    /// vault's case behavior — the same behavior that decides whether an event
    /// names the schema outright — and a component short of a directory name
    /// reaches nothing.
    #[test]
    fn an_event_above_an_in_vault_schema_marks_it_on_the_vault_case_behavior() {
        for (sensitivity, spelling, reaches) in [
            (CaseSensitivity::Sensitive, "/vault/Notes", true),
            (CaseSensitivity::Sensitive, "/vault/Notes/schema.yml", true),
            (CaseSensitivity::Sensitive, "/vault/notes", false),
            (CaseSensitivity::Insensitive, "/vault/Notes", true),
            (CaseSensitivity::Insensitive, "/vault/notes", true),
            (
                CaseSensitivity::Insensitive,
                "/vault/notes/schema.yml",
                true,
            ),
            (CaseSensitivity::Insensitive, "/vault/notes-archive", false),
        ] {
            let state = state_with_in_vault_schema(sensitivity, "Notes/schema.yml");
            ingest(
                &state,
                Ok(Event::new(EventKind::Modify(ModifyKind::Any)).add_path(spelling.into())),
            );

            let mut locked = state.lock().unwrap();
            let marked = locked
                .pending
                .as_mut()
                .is_some_and(|pending| pending.batch.schema_dirty);
            assert_eq!(
                marked, reaches,
                "{sensitivity:?} vault, event at {spelling}"
            );
        }
    }

    #[test]
    fn pathless_relevant_event_widens_both_scopes() {
        let state = state();
        ingest(&state, Ok(Event::new(EventKind::Other)));
        let mut locked = state.lock().unwrap();
        assert_eq!(
            locked.pending.as_mut().unwrap().batch.rescans,
            BTreeSet::from([RescanScope::Vault, RescanScope::Schema])
        );
    }

    /// The vault root is the load-bearing row: inotify reports an open of a
    /// watched directory at the directory's own path, so a read of the root
    /// must record nothing — no dirty path, no rescan, no terminal.
    #[test]
    fn every_access_only_event_is_ignored() {
        for path in ["/vault/note.md", "/vault"] {
            for kind in [
                AccessKind::Any,
                AccessKind::Read,
                AccessKind::Open(AccessMode::Write),
                AccessKind::Close(AccessMode::Write),
                AccessKind::Other,
            ] {
                let state = state();
                ingest(
                    &state,
                    Ok(Event::new(EventKind::Access(kind)).add_path(path.into())),
                );
                let locked = state.lock().unwrap();
                assert!(locked.pending.is_none(), "{kind:?} at {path}");
                assert!(locked.terminal.is_none(), "{kind:?} at {path}");
            }
        }
    }

    #[test]
    fn a_saturated_wake_keeps_every_dirty_path_in_shared_state() {
        let state = state();
        let (wake, receiver) = mpsc::sync_channel(1);
        for path in ["/vault/first.md", "/vault/second.md"] {
            ingest(
                &state,
                Ok(Event::new(EventKind::Modify(ModifyKind::Any)).add_path(path.into())),
            );
            let _ = wake.try_send(());
        }
        assert!(matches!(
            wake.try_send(()),
            Err(mpsc::TrySendError::Full(()))
        ));
        assert_eq!(receiver.try_recv(), Ok(()));
        let mut locked = state.lock().unwrap();
        let paths: Vec<_> = locked
            .pending
            .as_mut()
            .unwrap()
            .batch
            .vault_roots
            .iter()
            .map(|path| path.as_path())
            .collect();
        assert_eq!(paths, [Path::new("first.md"), Path::new("second.md")]);
    }

    /// An event under any dot-led segment, at the vault root or nested, is
    /// dropped as outside the vault, so only the ordinary path survives.
    #[test]
    fn events_under_any_dot_led_segment_are_dropped_and_ordinary_paths_survive() {
        let state = state();
        ingest(
            &state,
            Ok(Event::new(EventKind::Modify(ModifyKind::Any))
                .add_path("/vault/.norn/tmp/shadow".into())
                .add_path("/vault/notes/.norn/tmp/document.md".into())
                .add_path("/vault/notes/.draft.md".into())
                .add_path("/vault/notes/document.md".into())),
        );
        let mut locked = state.lock().unwrap();
        let paths: Vec<_> = locked
            .pending
            .as_mut()
            .unwrap()
            .batch
            .vault_roots
            .iter()
            .map(|p| p.as_path())
            .collect();
        assert_eq!(paths, [Path::new("notes/document.md")]);
    }

    /// **A control file's event survives the dot-led drop.** `.norn` is
    /// dot-led, yet an event at a control file the watcher was given, or at a
    /// folder above it, is still a dirty root, so the caller sees the control
    /// file change; another name beneath `.norn` is still dropped.
    #[test]
    fn an_event_at_or_above_a_control_file_survives_the_dot_led_drop() {
        let state = state();
        state.lock().unwrap().control = vec![
            normalizer()
                .normalize(Path::new(".norn/config.toml"))
                .unwrap(),
        ];
        ingest(
            &state,
            Ok(Event::new(EventKind::Modify(ModifyKind::Any))
                .add_path("/vault/.norn/config.toml".into())
                .add_path("/vault/.norn".into())
                .add_path("/vault/.norn/notes.md".into())
                .add_path("/vault/.trash/note.md".into())),
        );
        let mut locked = state.lock().unwrap();
        let mut paths: Vec<_> = locked
            .batch()
            .vault_roots
            .iter()
            .map(|p| p.as_path().to_path_buf())
            .collect();
        paths.sort();
        assert_eq!(
            paths,
            [PathBuf::from(".norn"), PathBuf::from(".norn/config.toml")]
        );
    }

    /// An event naming only the vault root's own directory entry is a fact
    /// about that entry and nothing else.
    ///
    /// The forbidden shape is widening it to [`RescanScope::Vault`]. That
    /// widening costs a full tree walk and publishes watcher overflow — the
    /// report that the path set was lost — for an event that lost nothing. A
    /// fresh vault, whose root is created moments before coverage is
    /// installed, produces exactly this event on every attach.
    #[test]
    fn a_vault_root_event_naming_only_its_entry_widens_nothing() {
        for &kind in NAMES_ONLY_THE_DIRECTORY {
            let state = state();
            ingest(&state, Ok(Event::new(kind).add_path("/vault".into())));

            let mut locked = state.lock().unwrap();
            assert!(locked.terminal.is_none(), "{kind:?}");
            assert!(
                locked.pending.as_mut().is_none(),
                "an event on the vault root itself produced invalidation work: {kind:?}"
            );
        }
    }

    /// **The bar under the drop at the vault root.** The drop set is closed,
    /// and every other kind at the root still widens.
    ///
    /// The forbidden shape is silence for whatever kind is not one of the
    /// three named. `Create(CreateKind::Other)` is what macOS reports when a
    /// volume is mounted over the watched path: the whole tree is replaced,
    /// no per-item event describes it, and a subscription that recorded
    /// nothing would go on answering from the tree that is no longer there.
    #[test]
    fn a_vault_root_event_that_can_replace_the_tree_widens_to_a_vault_rescan() {
        for &kind in REPLACES_WHAT_THE_DIRECTORY_HOLDS {
            let state = state();
            ingest(&state, Ok(Event::new(kind).add_path("/vault".into())));

            let mut locked = state.lock().unwrap();
            assert!(locked.terminal.is_none(), "{kind:?}");
            let batch = &locked
                .pending
                .as_mut()
                .unwrap_or_else(|| {
                    panic!("an event that can substitute the whole vault tree recorded nothing: {kind:?}")
                })
                .batch;
            assert_eq!(
                batch.rescans,
                BTreeSet::from([RescanScope::Vault]),
                "{kind:?}"
            );
        }
    }

    /// The schema parent's edge covers one file, so an event naming only that
    /// directory entry carries nothing about the schema source.
    ///
    /// The forbidden shape is [`RescanScope::Schema`] for any event that
    /// happens to name the directory. That parent is often a directory the
    /// vault does not own — a mount point, a configuration directory — whose
    /// ordinary metadata churn would otherwise reload the schema on every
    /// touch.
    #[test]
    fn a_schema_parent_event_naming_only_its_entry_widens_nothing() {
        for &kind in NAMES_ONLY_THE_DIRECTORY {
            let state = state_with(external_schema("/etc/norn/schemas"));
            ingest(
                &state,
                Ok(Event::new(kind).add_path("/etc/norn/schemas".into())),
            );

            let mut locked = state.lock().unwrap();
            assert!(locked.terminal.is_none(), "{kind:?}");
            assert!(
                locked.pending.as_mut().is_none(),
                "an event on the schema parent itself produced invalidation work: {kind:?}"
            );
        }
    }

    /// **The bar under the drop at the schema parent.** Everything the drop
    /// does not name still reaches the schema.
    #[test]
    fn the_schema_parent_drop_reaches_neither_the_file_nor_the_other_kinds() {
        let state = state_with(external_schema("/etc/norn/schemas"));
        ingest(
            &state,
            Ok(
                Event::new(EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)))
                    .add_path("/etc/norn/schemas/schema.yml".into()),
            ),
        );
        assert!(
            state
                .lock()
                .unwrap()
                .pending
                .as_ref()
                .unwrap()
                .batch
                .schema_dirty,
            "an event at the schema file itself was dropped with the parent's noise"
        );

        for &kind in REPLACES_WHAT_THE_DIRECTORY_HOLDS {
            let state = state_with(external_schema("/etc/norn/schemas"));
            ingest(
                &state,
                Ok(Event::new(kind).add_path("/etc/norn/schemas".into())),
            );

            let mut locked = state.lock().unwrap();
            let batch = &locked
                .pending
                .as_mut()
                .unwrap_or_else(|| {
                    panic!("an event that can substitute the schema directory recorded nothing: {kind:?}")
                })
                .batch;
            assert_eq!(
                batch.rescans,
                BTreeSet::from([RescanScope::Schema]),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_benign_vault_root_event_keeps_the_paths_already_named() {
        let state = state();
        ingest(
            &state,
            Ok(Event::new(EventKind::Modify(ModifyKind::Any)).add_path("/vault/note.md".into())),
        );
        ingest(
            &state,
            Ok(
                Event::new(EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)))
                    .add_path("/vault".into()),
            ),
        );

        let mut locked = state.lock().unwrap();
        let batch = &locked
            .pending
            .as_mut()
            .expect("the earlier path fact")
            .batch;
        assert_eq!(
            batch
                .vault_roots
                .iter()
                .map(|path| path.as_path())
                .collect::<Vec<_>>(),
            [Path::new("note.md")]
        );
        assert!(batch.rescans.is_empty());
    }

    /// The backend's own report that the path set is incomplete still widens,
    /// and takes the exact paths of its batch with it.
    #[test]
    fn a_backend_rescan_flag_widens_both_scopes_and_drops_exact_paths() {
        let state = state();
        ingest(
            &state,
            Ok(Event::new(EventKind::Modify(ModifyKind::Any)).add_path("/vault/before.md".into())),
        );
        ingest(
            &state,
            Ok(Event::new(EventKind::Other)
                .add_path("/vault/dropped.md".into())
                .set_flag(Flag::Rescan)),
        );
        ingest(
            &state,
            Ok(Event::new(EventKind::Modify(ModifyKind::Any)).add_path("/vault/after.md".into())),
        );

        let mut locked = state.lock().unwrap();
        let batch = &locked.pending.as_mut().unwrap().batch;
        assert_eq!(
            batch.rescans,
            BTreeSet::from([RescanScope::Vault, RescanScope::Schema])
        );
        assert!(
            batch.vault_roots.is_empty(),
            "a widened batch kept exact paths, which reads as a complete path set"
        );
    }

    #[test]
    fn root_lifecycle_event_is_terminal() {
        let state = state();
        ingest(
            &state,
            Ok(Event::new(EventKind::Remove(RemoveKind::Folder)).add_path("/vault".into())),
        );
        assert_eq!(
            state.lock().unwrap().terminal,
            Some(WatchError::CoverageLost(PathBuf::from("/vault")))
        );
    }

    #[test]
    fn the_first_terminal_cause_is_preserved() {
        let state = state();
        ingest(
            &state,
            Ok(Event::new(EventKind::Remove(RemoveKind::Folder)).add_path("/vault".into())),
        );
        ingest(&state, Err(notify::Error::generic("later backend noise")));

        assert_eq!(
            state.lock().unwrap().terminal,
            Some(WatchError::CoverageLost(PathBuf::from("/vault")))
        );
    }

    #[test]
    fn a_queued_wake_cannot_starve_the_maximum_batch_age() {
        let state = state();
        {
            let mut locked = state.lock().unwrap();
            let now = Instant::now();
            locked.pending = Some(Pending {
                batch: Batch {
                    vault_roots: BTreeSet::from([locked
                        .normalizer
                        .normalize(Path::new("changed.md"))
                        .unwrap()]),
                    ..Batch::default()
                },
                first: now - MAX_BATCH_AGE,
                last: now,
            });
        }
        let (wake_tx, wake_rx) = mpsc::sync_channel(1);
        wake_tx.try_send(()).unwrap();
        drop(wake_tx);
        let (output_tx, output_rx) = mpsc::sync_channel(1);

        let worker = thread::spawn(move || {
            run_coalescer(state, Arc::new(Condvar::new()), wake_rx, output_tx);
        });
        let batch = output_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("the hard deadline to outrank the queued wake")
            .expect("a batch");
        worker.join().unwrap();

        assert!(
            batch
                .vault_roots()
                .iter()
                .any(|path| path.as_path() == Path::new("changed.md"))
        );
    }

    #[test]
    fn authored_caps_cover_the_generated_profiles_they_name() {
        const {
            assert!(DIRTY_ROOT_CAP >= 6_000 + 6 * 220);
            assert!(OWN_WRITE_CAP >= 2 * 2_000);
        }
    }

    #[test]
    fn reaching_the_dirty_cap_clears_exact_roots_into_a_sticky_vault_rescan() {
        let state = state();
        for index in 0..DIRTY_ROOT_CAP {
            ingest(
                &state,
                Ok(Event::new(EventKind::Modify(ModifyKind::Any))
                    .add_path(PathBuf::from(format!("/vault/{index}.md")))),
            );
        }
        ingest(
            &state,
            Ok(Event::new(EventKind::Modify(ModifyKind::Any))
                .add_path("/vault/after-cap.md".into())),
        );

        let mut locked = state.lock().unwrap();
        let batch = &locked.pending.as_mut().unwrap().batch;
        assert!(batch.vault_roots.is_empty());
        assert_eq!(batch.rescans, BTreeSet::from([RescanScope::Vault]));
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement for alternate absolute root spellings.
    fn own_writes_accept_an_absolute_path_under_the_canonical_root() {
        let (scratch, _ledger, mut recorder) = own_write_harness("watch-canonical-recorder");
        let path = scratch.place("note.md", b"bytes");
        recorder.root = std::fs::canonicalize(&recorder.root).expect("a canonical vault root");

        assert_eq!(
            recorder.normalize(&path).unwrap().as_path(),
            Path::new("note.md")
        );
    }

    #[test]
    fn present_suppression_requires_the_content_hash_even_when_stat_and_identity_match() {
        let (scratch, _, _) = own_write_harness("watch-present-hash");
        let path = scratch.place("same-stat.md", b"actual");
        let mut claimed = observed(&path);
        claimed.content_hash = ContentHash::of(b"forged");
        assert_eq!(claimed.len, 6);
        assert!(!matches_expected(&path, &Expected::Present(claimed)));
        assert!(matches_expected(&path, &Expected::Present(observed(&path))));
    }

    #[cfg(unix)]
    #[test]
    #[allow(clippy::disallowed_methods)] // Test scaffolding: arrange a dangling name.
    fn absent_suppression_requires_explicit_absence() {
        use std::os::unix::fs::symlink;

        let (scratch, _, _) = own_write_harness("watch-absence");
        let absent = scratch.at("absent.md");
        assert!(matches_expected(&absent, &Expected::Absent));
        let present = scratch.place("present.md", b"bytes");
        assert!(!matches_expected(&present, &Expected::Absent));
        let dangling = scratch.at("dangling.md");
        symlink(scratch.at("missing-target"), &dangling).unwrap();
        assert!(!matches_expected(&dangling, &Expected::Absent));
    }

    #[test]
    fn latest_outcome_for_a_path_wins() {
        let (scratch, ledger, recorder) = own_write_harness("watch-latest");
        let path = scratch.place("note.md", b"before removal");
        let state = observed(&path);
        recorder
            .acted(&act(&path, AfterState::Present(state)))
            .unwrap();
        recorder.acted(&act(&path, AfterState::Absent)).unwrap();
        let normalized = recorder.normalize(&path).unwrap();
        assert!(matches!(
            ledger.lock().unwrap().entries[&normalized].expected,
            Expected::Absent
        ));
    }

    #[test]
    fn unrelated_batch_does_not_consume_a_recorded_outcome() {
        let (scratch, ledger, recorder) = own_write_harness("watch-unrelated");
        let path = scratch.place("ours.md", b"ours");
        recorder
            .acted(&act(&path, AfterState::Present(observed(&path))))
            .unwrap();
        let batch = suppress(&recorder.root, &ledger, dirty(&recorder, &["other.md"]));
        assert_eq!(batch.vault_roots().len(), 1);
        assert!(
            ledger
                .lock()
                .unwrap()
                .entries
                .contains_key(&recorder.normalize(&path).unwrap())
        );
    }

    /// **An own write reported twice is an echo both times.** FSEvents can
    /// report one write in two deliveries; while the path still holds what was
    /// published, the second report is the same write and heals nothing.
    #[test]
    fn an_own_write_reported_twice_is_suppressed_both_times() {
        let (scratch, ledger, recorder) = own_write_harness("watch-reported-twice");
        let path = scratch.place("ours.md", b"ours");
        recorder
            .acted(&act(&path, AfterState::Present(observed(&path))))
            .unwrap();
        for delivery in ["first", "second"] {
            let batch = suppress(&recorder.root, &ledger, dirty(&recorder, &["ours.md"]));
            assert!(
                batch.vault_roots().is_empty(),
                "the {delivery} report of an own write was delivered as a change"
            );
        }
    }

    /// **An own removal reported twice is an echo both times.** An absent path
    /// has no spelling to ask after, and a foreign create at any spelling makes
    /// it present, which the content comparison already refuses.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn an_own_removal_reported_twice_is_suppressed_both_times() {
        let (scratch, ledger, recorder) = own_write_harness("watch-removed-twice");
        let path = scratch.place("gone.md", b"gone");
        std::fs::remove_file(&path).unwrap();
        recorder.acted(&act(&path, AfterState::Absent)).unwrap();
        for delivery in ["first", "second"] {
            let batch = suppress(&recorder.root, &ledger, dirty(&recorder, &["gone.md"]));
            assert!(
                batch.vault_roots().is_empty(),
                "the {delivery} report of an own removal was delivered as a change"
            );
        }

        scratch.place("Gone.md", b"theirs");
        let created = suppress(&recorder.root, &ledger, dirty(&recorder, &["Gone.md"]));
        assert_eq!(created.vault_roots().len(), 1);
    }

    /// **A matched echo leaves the path open to the next foreign change.** The
    /// entry outlives its first match, so what keeps a later edit from being
    /// absorbed is the comparison against what was published.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_foreign_change_after_a_suppressed_echo_is_delivered() {
        let (scratch, ledger, recorder) = own_write_harness("watch-after-echo");
        let path = scratch.place("ours.md", b"ours");
        recorder
            .acted(&act(&path, AfterState::Present(observed(&path))))
            .unwrap();
        let echo = suppress(&recorder.root, &ledger, dirty(&recorder, &["ours.md"]));
        assert!(echo.vault_roots().is_empty());

        std::fs::write(&path, b"theirs, longer").unwrap();
        let foreign = suppress(&recorder.root, &ledger, dirty(&recorder, &["ours.md"]));
        assert_eq!(foreign.vault_roots().len(), 1);

        std::fs::remove_file(&path).unwrap();
        let removed = suppress(&recorder.root, &ledger, dirty(&recorder, &["ours.md"]));
        assert_eq!(removed.vault_roots().len(), 1);
    }

    /// **A foreign respell after an echo is delivered on a folding root.** Both
    /// spellings are one ledger key and the bytes did not move, so the content
    /// comparison alone would take the respell for the published write; a
    /// repeat match also asks the volume which spelling it stores.
    #[test]
    #[allow(clippy::disallowed_methods)] // Test arrangement inside Scratch-owned paths.
    fn a_foreign_respell_after_a_suppressed_echo_is_delivered_on_a_folding_root() {
        let (scratch, ledger, recorder) = own_write_harness("watch-respell-after-echo");
        if !(cfg!(target_os = "macos")
            && norn_testkit::churn::runs_where_the_volume_folds(
                norn_testkit::churn::folding(&scratch.at("")).expect("the scratch volume"),
                "a foreign respell after an echo",
            ))
        {
            return;
        }
        let path = scratch.place("ours.md", b"ours");
        recorder
            .acted(&act(&path, AfterState::Present(observed(&path))))
            .unwrap();
        let echo = suppress(&recorder.root, &ledger, dirty(&recorder, &["ours.md"]));
        assert!(echo.vault_roots().is_empty());

        std::fs::rename(&path, scratch.at("Ours.md")).unwrap();
        let respelled = suppress(&recorder.root, &ledger, dirty(&recorder, &["Ours.md"]));
        assert_eq!(
            respelled.vault_roots().len(),
            1,
            "a foreign respell of an own write was taken for its echo"
        );
    }

    /// **Recording prunes expired outcomes before it weighs the cap.** Matched
    /// outcomes stand until they expire, so a ledger pruned only by a delivered
    /// batch would count outcomes nothing can match any longer.
    #[test]
    fn recording_prunes_expired_outcomes_before_the_cap() {
        let (_scratch, ledger, recorder) = own_write_harness("watch-ledger-prune");
        let expired = Instant::now() - OWN_WRITE_TTL - Duration::from_millis(1);
        for index in 0..OWN_WRITE_CAP - 1 {
            let path = recorder
                .normalizer
                .normalize(Path::new(&format!("{index}.md")))
                .unwrap();
            ledger.lock().unwrap().entries.insert(
                path,
                LedgerEntry::new(
                    Expected::Absent,
                    OsString::from(format!("{index}.md")),
                    true,
                )
                .recorded_at(expired),
            );
        }
        let fresh = recorder
            .normalizer
            .normalize(Path::new("fresh.md"))
            .unwrap();
        recorder.record(fresh.clone(), Expected::Absent);
        let ledger = ledger.lock().unwrap();
        assert_eq!(ledger.entries.len(), 1, "the expired outcomes were kept");
        assert!(ledger.entries.contains_key(&fresh));
    }

    /// **A suppressed root takes nothing with it.**
    ///
    /// Suppression drops the roots an own write accounts for, and it is the
    /// last edit a delivered batch takes. A covering root can be one of them,
    /// and what stood under it was never own-written — so coverage is read
    /// after suppression, where the set is the one the consumer gets. Reading
    /// it before would have this batch settle empty and leave the row under the
    /// dropped root standing until the next attach heal.
    #[test]
    fn a_suppressed_covering_root_leaves_behind_what_it_stood_over() {
        let (_scratch, ledger, recorder) = own_write_harness("watch-suppressed-cover");
        let cover = recorder.normalizer.normalize(Path::new("archive")).unwrap();
        ledger.lock().unwrap().entries.insert(
            cover,
            LedgerEntry::new(Expected::Absent, OsString::from("archive"), false),
        );
        let state = Arc::new(Mutex::new(State::new(
            recorder.root.clone(),
            recorder.root.clone(),
            Vec::new(),
            Identity { dev: 0, ino: 0 },
            recorder.normalizer.clone(),
            SchemaLocation::InVault(
                recorder
                    .normalizer
                    .normalize(Path::new("schema.yml"))
                    .unwrap(),
            ),
            ledger,
        )));
        for name in ["archive", "archive/note.md"] {
            ingest(
                &state,
                Ok(Event::new(EventKind::Remove(RemoveKind::Any))
                    .add_path(recorder.root.join(name))),
            );
        }

        let batch = settled(&state);
        let paths: Vec<_> = batch.vault_roots().iter().map(|p| p.as_path()).collect();
        assert_eq!(
            paths,
            [Path::new("archive/note.md")],
            "the cover carried away a root no own write accounted for"
        );
    }

    #[test]
    fn expired_outcome_fails_open_and_is_not_suppressed() {
        let (scratch, ledger, recorder) = own_write_harness("watch-expired");
        let path = scratch.place("old.md", b"old");
        let normalized = recorder.normalize(&path).unwrap();
        ledger.lock().unwrap().entries.insert(
            normalized,
            LedgerEntry::new(
                Expected::Present(observed(&path)),
                OsString::from("old.md"),
                false,
            )
            .recorded_at(Instant::now() - OWN_WRITE_TTL - Duration::from_millis(1)),
        );
        let batch = suppress(&recorder.root, &ledger, dirty(&recorder, &["old.md"]));
        assert_eq!(batch.vault_roots().len(), 1);
        assert!(ledger.lock().unwrap().entries.is_empty());
    }

    #[test]
    fn reaching_the_ledger_cap_clears_it_and_fails_open() {
        let (_scratch, ledger, recorder) = own_write_harness("watch-ledger-cap");
        for index in 0..OWN_WRITE_CAP {
            recorder.record(
                recorder
                    .normalizer
                    .normalize(Path::new(&format!("{index}.md")))
                    .unwrap(),
                Expected::Absent,
            );
        }
        assert!(ledger.lock().unwrap().entries.is_empty());
        let batch = suppress(&recorder.root, &ledger, dirty(&recorder, &["0.md"]));
        assert_eq!(batch.vault_roots().len(), 1);
    }

    /// **A respell's two spellings are one ledger entry on a folding root.**
    /// What is recorded at the new spelling is found under the old one, so the
    /// event the rename reports under either is the recorded one.
    #[test]
    fn a_respell_recorded_at_one_spelling_is_found_at_the_other_on_a_folding_root() {
        let (scratch, ledger, mut recorder) = own_write_harness("watch-respelled");
        recorder.normalizer = PathNormalizer::for_sensitivity(CaseSensitivity::Insensitive);
        let path = scratch.place("Note.md", b"respelled");
        recorder
            .acted(&act(&path, AfterState::Present(observed(&path))))
            .unwrap();

        let old = recorder.normalize(Path::new("note.md")).unwrap();
        assert!(
            ledger.lock().unwrap().entries.contains_key(&old),
            "the old spelling's event would not find the entry the respell recorded"
        );
    }

    /// A move is recorded as its two publications: the destination present
    /// and the source absent.
    #[test]
    fn a_move_records_the_present_destination_and_absent_source() {
        let (scratch, ledger, recorder) = own_write_harness("watch-moved");
        let destination = scratch.place("to.md", b"moved");
        let state = observed(&destination);
        recorder
            .acted(&act(&destination, AfterState::Present(state)))
            .unwrap();
        recorder
            .acted(&act(&scratch.at("from.md"), AfterState::Absent))
            .unwrap();
        let ledger = ledger.lock().unwrap();
        assert!(matches!(
            ledger.entries[&recorder.normalize(&scratch.at("from.md")).unwrap()].expected,
            Expected::Absent
        ));
        assert!(
            matches!(ledger.entries[&recorder.normalize(&destination).unwrap()].expected, Expected::Present(found) if found == state)
        );
    }
}

#[cfg(test)]
mod observation_tests;
