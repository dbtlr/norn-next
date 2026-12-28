//! Isolating the machine-wide things a suite's cases cannot share.
//!
//! A test binary runs its cases on several threads and the runner runs several
//! binaries at once, so every case shares the machine with siblings it never
//! names. Most subjects tolerate that: two temporary trees do not collide, and
//! two stores are two files. Some do not, and this module is where those are
//! held apart.
//!
//! # A lease is the seam, and the watcher is its first holder
//!
//! [`REAL_WATCHER`] names the one machine-wide service a case can starve. A
//! platform filesystem watcher is a subscription to a service the operating
//! system runs once for the whole machine, and that service degrades by going
//! silent: past some number of live subscriptions it reports **nothing at all**
//! to some of them rather than reporting late. A case whose watcher is one of
//! the silent ones waits out its whole budget and then reports the paths it
//! never saw, which reads as a fidelity defect in the watcher and is a
//! statement about how many sibling processes were running.
//!
//! So a case that owns a real platform watcher holds [`REAL_WATCHER`] for the
//! window that watcher is live. The lease is taken where the watcher is
//! installed rather than where the run began, so it counts every binary the
//! runner started and every child those binaries re-execute. How many holders
//! it admits at once is the platform's, and the next section says which.
//!
//! # Linux shares the lease; every other platform holds it alone
//!
//! The silence is macOS's: every subscription there is a client of one
//! daemon, fseventsd, and that daemon is what goes quiet under a crowd. Linux
//! has no such daemon. Each watcher is an inotify instance of the process's
//! own, counted against a per-user instance limit and served by the kernel, and
//! the host suites pass with a dozen of them live at once, in one process or in
//! twelve. So the lease has two kinds of hold:
//!
//! - **An ordinary hold**, [`Lease::hold`], is what a case that attaches a
//!   production host takes. On Linux it is shared: any number of ordinary
//!   holders are live at once, in one process or in several. On every other
//!   platform it is exclusive.
//! - **An exclusive hold**, [`Lease::hold_exclusive`], is what the
//!   watcher-fidelity suites take: the cases that state what the platform
//!   watcher itself delivers, which are the cases a crowd of sibling watchers
//!   would turn into statements about the crowd. It excludes every other hold
//!   on every platform.
//!
//! [`ORDINARY_HOLDS_SHARE`] is the switch. Off Linux both kinds are exclusive,
//! so exactly one holder is live on macOS, as before the lease had two kinds.
//!
//! **Shared and exclusive locks on one file, rather than a number of slot
//! files.** A slot count is a number to choose and to keep in step with the
//! runner, and an exclusive window over slots means taking every slot in turn.
//! A shared lock needs no count, and the exclusive window is the lock's other
//! mode. What it costs is the holder record: one file cannot carry the name of
//! every holder sharing it, so each holder writes a record of its own (below).
//!
//! **No bound on how many ordinary holders are live, beyond the runner's.** The
//! count is the test threads of every binary running at once, and the limit it
//! meets is the per-user inotify instance limit (`fs.inotify.max_user_instances`),
//! whose kernel default is 128. A runner's limit is whatever its image sets,
//! and `/proc/sys/fs/inotify/max_user_instances` on the runner reads it. One
//! attached host installs one inotify instance, for its one subscription, so
//! four test threads are four live instances per binary and twelve are
//! twelve; with the runner's four binaries at once, that is at most sixteen
//! at four threads and forty-eight at twelve. A case that attaches a few
//! vaults at once multiplies that by a few: at four threads the product stays
//! well inside the default, and at twelve it can reach it. The watches
//! inside each instance, one per covered directory, count against
//! `fs.inotify.max_user_watches`, and a test vault covers a handful.
//!
//! # An exclusive waiter is not starved by a stream of ordinary holders
//!
//! A shared lock admits a new shared holder while an exclusive waiter is
//! queued, so ordinary holders that overlap one another would keep the lease
//! from ever coming free. Each lease therefore has a turnstile beside it, a
//! second lock file. An exclusive waiter stands in the turnstile, exclusively,
//! for as long as it waits; an ordinary hold passes through it, shared, on its
//! way to the lease and cannot pass while a waiter stands there.
//!
//! So once an exclusive waiter is in the turnstile no new ordinary holder
//! lands, and the holders already in drain side by side. What bounds that wait
//! is what bounds every acquisition: [`HOLDER_PATIENCE`] on the oldest holder
//! still in, which a stuck one stays, and the acquisition wall. A failure names
//! that oldest holder. An ordinary hold that is held at the turnstile names
//! the same holders, because those are what it is queued behind, and says an
//! exclusive hold is waiting ahead of it.
//!
//! # A stream of exclusive holders holds ordinary waiters out while it lasts
//!
//! The turnstile gives exclusive waiters priority and ordinary holders no turn
//! of their own. While one exclusive hold holds and the next exclusive waiter
//! stands in the turnstile behind it, no ordinary hold passes. A stream here
//! is exclusive holds that hand over to one another in that way, each letting
//! go while the next waiter stands in the turnstile, and it keeps every
//! ordinary waiter out for as long as it lasts, however long that is. A
//! hand-over with nobody in the turnstile is a gap: an ordinary waiter that
//! looks inside it lands, and the exclusive waiter arriving after it waits for
//! that holder as for any other.
//!
//! What bounds that wait is the acquisition wall alone. Every hand-over puts a
//! different exclusive holder's record in front of the waiter, so
//! [`HOLDER_PATIENCE`] re-arms at each one and never fires: the queue is
//! moving, and the patience is for a holder that stopped. The wall's failure
//! is reported against the wall the caller passed rather than the patience,
//! says nothing about a holder that stopped, and names what was ahead at its
//! last look: the exclusive holder, or, in the middle of a hand-over, the
//! exclusive hold waiting in the turnstile.
//!
//! One stall blanks that name. An ordinary waiter lets go of the turnstile
//! before it reads the records, so one that passed the turnstile, was refused
//! the lease and then stood still across a whole hand-over can read the
//! instant in which the old holder's record is withdrawn and the new holder's
//! is not yet published. That look names a holder that recorded nothing, and
//! the next look names the new holder. The window is accepted: it costs a
//! diagnostic one name and never an admission, and reading the records under
//! the turnstile would make every refused look hold exclusive waiters out of
//! it for the length of a directory read.
//!
//! This is accepted rather than given a turn for ordinary holders. The
//! exclusive holders are the watcher-fidelity cases: each holds for one case's
//! watcher window, a stream needs one of them waiting while another holds, and
//! the stream ends when the binaries running them do.
//!
//! # A holder records itself in a file of its own
//!
//! Every holder, of either kind, writes a record — its pid, the key, the kind
//! of hold and when it took it — into a file of its own in the lease's
//! holders directory, and keeps that file locked for as long as it holds. A
//! waiter lists the directory and names the oldest record whose file is still
//! locked, which is the holder it has been behind longest, and says how many
//! more stand beside it. A record whose file it can lock is one whose holder
//! died without withdrawing it, and the waiter removes it rather than naming a
//! pid that holds nothing. The record is published under its final name only
//! once it is locked, so a waiter never reads a live holder's record as a dead
//! one.
//!
//! # Exclusion joins here; partitioning is the other door
//!
//! A second isolation concern joins here rather than bringing a second
//! mechanism: a hold is keyed, and a key is what a new concern declares.
//!
//! **What joins here is exclusion**: concerns whose subject is one machine-wide
//! thing that has to be used by one holder at a time. Such a concern takes
//! [`Lease::hold_exclusive`]; the shared ordinary hold is shaped by the
//! watcher's platforms, and a concern whose platforms tolerate a crowd
//! differently says so where it declares its key. The other family is
//! **partitioning** — a run wanting state of its own rather than a turn at
//! shared state — and that is [`crate::process::Sandbox`]'s: a private
//! directory tree per run, with `HOME`, `TMPDIR` and the XDG variables pointed
//! inside it. A concern that would be satisfied by a directory nobody else
//! writes belongs there and not here; a concern that is still one thing after
//! every run has its own directory belongs here.
//!
//! The two doors meet in one place, and it is deliberate: a sandbox forwards
//! this module's resolved [`root`] to the child it spawns, so a run that is
//! partitioned for everything else is still queued against the same leases as
//! its parent. Partitioning the lease root instead would give a child a lease
//! nobody else contends for, which reads as isolation and excludes nothing.
//!
//! **Scratch-tree isolation joined at the partition door.** A generated tree
//! is a directory nobody else writes, not a turn at shared state. In
//! `norn-fixtures`, every scratch tree the calibration, determinism, knobs
//! and preconditions suites generate into is built on
//! [`crate::process::Sandbox`] rather than declaring a key here.
//!
//! # A lease is not reentrant
//!
//! [`Lease`] is a lock on an open file and it excludes per open file
//! description, which is what makes two threads of one binary exclude each
//! other — and it makes a second hold in the *same* test exclude it too. Left
//! to the lock, a case that takes an exclusive hold while already holding the
//! lease would wait out its whole acquisition bound against itself and then
//! name its own process as the holder, and off Linux an ordinary hold inside an
//! ordinary hold would do the same. On Linux the nested ordinary hold lands,
//! but only while no exclusive waiter stands in the turnstile; with one there
//! it waits at the turnstile behind a waiter that is waiting for it. So a
//! second hold of one lease on the thread that holds it is refused at once, on
//! every platform, with a panic that says so: the nesting is a harness defect,
//! and Linux, where it usually lands, is where most runs would otherwise miss
//! it. Each watcher window has exactly one hold: a helper that takes the lease
//! is the only thing that takes it, and its callers hold what it hands back
//! rather than taking one of their own.
//!
//! # The lock is a file lock, and that is what makes it cross-process
//!
//! [`Lease`] is a lock on an open file. Two properties are why:
//!
//! - **It is released when the holder dies.** A test that panics, and a
//!   process killed mid-run, both release — the lease, the turnstile a waiter
//!   stood in, and the lock on the holder's record. A lease built from a
//!   file's *existence* would leave a killed run's lease standing forever, and
//!   the next run would wait out its budget against a holder that is gone.
//! - **It excludes per open file description, not per process.** Two threads
//!   in one binary each open the lease file, and an exclusive hold on one
//!   excludes the other, which is the case the runner's own threads produce. A
//!   POSIX record lock is per-process and would let all four of a binary's
//!   test threads hold an exclusive lease at once — the exclusion nobody would
//!   notice was missing.
//!
//! # Acquisition is a budgeted wait, and what fires is per holder
//!
//! Taking a lease is [`crate::wait`]'s wait like any other: a bound, and a
//! failure naming the holder it was waiting on. Queueing behind other holders
//! is what the lease is *for*, so the thing worth diagnosing is not a long
//! queue but a holder that is stuck rather than working — and those two are
//! told apart by whether the queue is moving.
//!
//! So the acquisition carries two bounds over two different things, the same
//! way a [`Budget`] does:
//!
//! - [`HOLDER_PATIENCE`] is per holder, and it is what fires. Every look that
//!   finds a different oldest holder than the last one re-arms it, so a queue
//!   that is changing hands is never interrupted however deep it is.
//! - [`acquisition_budget`] is the wall on the whole acquisition, because a
//!   wait that runs on while it observes progress is a wait with no deadline
//!   at all — the shape [`crate::wait`] refuses to offer.
//!
//! The wall fits inside the full-regression memory job guard, which
//! is the constraint a depth-derived bound cannot meet: [`QUEUED_HOLDERS`]
//! holders at a fifteen-second hold window is hours, and a bound past the job's
//! own wall never fires. Under it a stuck holder ends the run as a job timeout
//! that names nothing, which is precisely the diagnostic this module exists to
//! produce.

use std::fs::TryLockError;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::wait::{Budget, FailureKind, Observed, WaitFailure, wait_until};

/// The lease a case holds while it owns a real platform watcher.
///
/// Every such case across the workspace names this one key, because the
/// service they contend for is one service. A suite that watches a real
/// filesystem and does not hold it is a suite that starves the others. A case
/// that attaches a production host takes an ordinary hold, [`Lease::hold`]; a
/// watcher-fidelity case takes [`Lease::hold_exclusive`].
pub const REAL_WATCHER: &str = "real-watcher";

/// Whether an ordinary hold shares the lease with other ordinary holds on this
/// platform.
///
/// True on Linux only, where each watcher is a kernel inotify instance of its
/// own process and a crowd of them stays heard. Everywhere else an ordinary
/// hold is exclusive, so one holder is live at a time; the module
/// documentation says why.
pub const ORDINARY_HOLDS_SHARE: bool = cfg!(target_os = "linux");

/// The real-watcher holders that can be queued ahead of one case, where
/// holders queue one at a time.
///
/// **A census, written as its two factors.** Cases across the workspace hold
/// [`REAL_WATCHER`] by the hundred, and which ones is a rule rather than a
/// list: a case takes it when it attaches a vault through the host's production
/// ops or establishes a native filesystem subscription, because both install a
/// real platform watcher. The host's in-crate production suite holds most of
/// them. Beside it, a host integration target that serves through the attach
/// module those targets share takes one per attachment there; a target that
/// composes its own host takes its own, which the crash-recovery,
/// descriptor-budget and lockdown targets each do; and the filesystem crate
/// holds it in both its in-crate watch suite and its watcher target. The runner
/// starts up to four binaries of them at once, so the depth is written
/// `160 * 4`. Both factors are here rather than the product alone, because a
/// suite that gains cases moves one of them and a runner configured differently
/// moves the other.
///
/// **It is the depth of the serial queue, which is the queue off Linux.** Where
/// every hold is exclusive each holder ahead is one hold window. On Linux
/// ordinary holders do not queue behind one another: an ordinary hold waits
/// only for an exclusive holder, or for an exclusive waiter standing in the
/// turnstile, and an exclusive hold waits for the exclusive waiters ahead of it
/// and for the ordinary holders in flight when it reached the turnstile, which
/// drain side by side in about one hold window. The queue ahead of an
/// exclusive hold on Linux is therefore shorter than this depth. The queue
/// ahead of an ordinary hold there is every exclusive hold that keeps arriving
/// while it waits, because the turnstile gives it no turn, and it lasts as long
/// as that stream does; the module documentation says why that is accepted.
/// That wait is the one this depth does not describe: the patience re-arms at
/// every hand-over in the stream, so the wall the depth derives is all that
/// ends it.
///
/// **The first factor is a round figure for that census rather than a headcount
/// of it**, and it can be: the number is a queue depth and not a measurement —
/// queueing behind holders that are working is what the lease is for — and the
/// product it forms with the hold windows the cases here take is capped by
/// [`ACQUISITION_WALL`] well before the last holder in it, so a case arriving or
/// leaving does not move the bound. It stays a figure for the census all the
/// same: at a hold window short enough for the depth to come in under the
/// ceiling the depth is what binds, and a factor under the population derives a
/// wall a working queue outruns. It sizes the wall in [`acquisition_budget`],
/// and what actually diagnoses a stuck holder is [`HOLDER_PATIENCE`].
pub const QUEUED_HOLDERS: u32 = 160 * 4;

/// How long one holder may stay the oldest a waiter is behind before the
/// waiter names it.
///
/// **This is the bound that fires, and it is per holder rather than per
/// acquisition.** A waiter blocked by several holders tracks the oldest of
/// them, the one it has been behind longest, and younger holders leaving or
/// arriving beside it do not move that. Once an exclusive waiter stands in the
/// turnstile no holder arrives, so what moves beside a stuck holder is the
/// working ones draining one by one; a waiter not yet in the turnstile can
/// also see holders that arrived between two of its looks. Either way a stuck
/// holder among working ones is named at this bound, rather than this bound
/// after the last working one has gone. A look that finds a different oldest
/// holder than the last one
/// re-arms it, so a queue that is changing hands runs on under the wall alone;
/// a record that has not moved for this long is a holder that stopped working
/// rather than one working slowly.
///
/// **The span held against it is a lower bound on how long the waiter saw one
/// record string unchanged**: it runs between two reads that both saw that
/// string, never through the time a look spent descheduled around its own read,
/// so a waiter starved on a busy runner cannot stretch a moving queue past it.
/// A string that recurs across hand-overs joins those standings; the
/// module's look tracker says which strings do and what that costs.
///
/// It is sized for the longest window a case honestly holds the lease: a whole
/// case rather than a single wait, since a case attaches a vault, runs a
/// sequence of waits over it, and detaches. Five minutes is far past any case
/// in the workspace suite and far inside [`MEMORY_JOB_WALL`].
///
/// One holder is outside that sizing by design — the soak lane's child holds
/// the lease for its whole hour-long load — and it is not a false diagnosis
/// waiting to happen, because that lane runs its one binary alone: nothing is
/// queued behind it to do the diagnosing.
pub const HOLDER_PATIENCE: Duration = Duration::from_secs(300);

/// The per-holder bound one acquisition runs under.
///
/// **Outside this module's own cases there is one of these and it is
/// [`HOLDER_PATIENCE`].** The other shape does not compile into a build that is
/// not running this module's tests, so no call site anywhere can widen the
/// bound past what [`ACQUISITION_WALL`] is sized against, or narrow it under
/// the window a case honestly holds the lease for. Moving the bound the
/// workspace runs under means moving the constant, which is where the relation
/// between the two is asserted.
#[derive(Debug, Clone, Copy)]
enum Patience {
    /// [`HOLDER_PATIENCE`], which is what every acquisition outside this
    /// module's tests runs under.
    Standing,
    /// A bound short enough to spend inside a case's own budget, so that the
    /// behavior five minutes describes can be driven in milliseconds.
    #[cfg(test)]
    Of(Duration),
}

impl Patience {
    fn bound(self) -> Duration {
        match self {
            Self::Standing => HOLDER_PATIENCE,
            #[cfg(test)]
            Self::Of(bound) => bound,
        }
    }
}

/// How a hold shares the lease with other holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Beside any number of other shared holds, and never beside an exclusive
    /// one.
    Shared,
    /// Alone.
    Exclusive,
}

impl Mode {
    /// The mode an ordinary hold takes on this platform.
    const ORDINARY: Mode = if ORDINARY_HOLDS_SHARE {
        Mode::Shared
    } else {
        Mode::Exclusive
    };

    /// How a holder record says it holds.
    fn word(self) -> &'static str {
        match self {
            Mode::Shared => "shared",
            Mode::Exclusive => "exclusively",
        }
    }
}

/// The full-regression memory job's wall, which every bound here must fire
/// inside of.
///
/// A bound past this is a bound that never fires: the job ends first, and it
/// ends naming a timeout rather than a holder.
pub const MEMORY_JOB_WALL: Duration = Duration::from_secs(20 * 60);

/// The ceiling on one acquisition, whatever the queue depth derives.
///
/// Three quarters of [`MEMORY_JOB_WALL`], so the wait fails inside the job and
/// leaves the rest of it for the case to report the failure and the runner to
/// collect it. The scheduled soak lane's wall is six times the memory job's, so a
/// ceiling that fits inside the shorter fits inside both.
pub const ACQUISITION_WALL: Duration = Duration::from_secs(15 * 60);

/// The bound on taking a lease, given the window one holder holds it for.
///
/// The work bound is the shorter of two real constraints: what a fully queued
/// acquisition can honestly take — [`QUEUED_HOLDERS`] hold windows, the serial
/// queue — and [`ACQUISITION_WALL`]. At a fifteen-second hold window the first
/// of those is hours and the ceiling is what binds; at a hold window short
/// enough that the depth comes in under the ceiling, the depth binds instead.
/// The same bound serves both kinds of hold and every platform. The serial
/// queue is the longest a queue of holders that each wait their turn can be
/// anywhere. An ordinary hold on Linux behind a stream of exclusive holds is
/// in no such queue, because it gets no turn: it waits for as long as the stream
/// lasts, the patience re-arms at every hand-over, and this bound is the only
/// one that ends the wait. Its failure is reported against this bound and
/// names the exclusive holder, or the exclusive hold in the turnstile, that was
/// ahead at the last look.
///
/// A probe makes a non-blocking lock attempt and reads the holder records.
/// Its ten-second allowance is independent of the holder's own probes:
/// descheduling a waiter must not turn a moving queue into a failure.
pub fn acquisition_budget(hold_window: Budget) -> Budget {
    Budget::new(
        hold_window
            .work()
            .saturating_mul(QUEUED_HOLDERS)
            .min(ACQUISITION_WALL),
        Duration::from_secs(10),
    )
}

/// The environment variable naming where the leases live.
///
/// A runner that needs them somewhere other than the system temporary
/// directory — a filesystem that supports locking, or a directory of its own so
/// that two independent runs on one machine do not queue against each other —
/// sets this.
///
/// **A lease excludes only across the runs that resolve it to the same
/// directory.** The subject [`REAL_WATCHER`] covers is one service per machine,
/// so two concurrent runs pointed at different roots take two lease files, queue
/// behind nobody, and install the watchers each is meant to be excluding — an
/// opt-out that reports nothing and shows up as the silent-watcher failures this
/// module exists to prevent. Giving a run a root of its own is therefore a
/// statement that it contends with nothing else on the machine, and a run
/// holding this key contends with every other one.
pub const ISOLATION_ROOT: &str = "NORN_TEST_ISOLATION_DIR";

/// The directory the lease files live in.
///
/// [`ISOLATION_ROOT`] when the environment names one, and a
/// `norn-test-isolation` directory under the system temporary directory
/// otherwise. It is derived either way: no absolute path is written here, so
/// the leases follow the machine the suite is running on.
pub fn root() -> PathBuf {
    std::env::var_os(ISOLATION_ROOT)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("norn-test-isolation"))
}

/// Where the lease named `key` lives under `root`.
///
/// The key is the file's stem, so a key is a plain word: it names a file, and
/// two keys that differ only by a path separator would otherwise name one.
fn lease_path(root: &Path, key: &str) -> PathBuf {
    assert!(
        !key.is_empty()
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        "a lease key is a word of ASCII letters, digits, dashes and underscores: {key:?}"
    );
    root.join(format!("{key}.lease"))
}

/// The three places one lease lives, side by side under the root.
struct LeaseFiles {
    /// The lock every holder takes, shared or exclusive.
    lock: PathBuf,
    /// The lock an exclusive waiter stands in and an ordinary hold passes
    /// through.
    turnstile: PathBuf,
    /// The directory each holder writes its own record into.
    holders: PathBuf,
}

impl LeaseFiles {
    fn under(root: &Path, key: &str) -> Self {
        let lock = lease_path(root, key);
        LeaseFiles {
            lock,
            turnstile: root.join(format!("{key}.turnstile")),
            holders: root.join(format!("{key}.holders")),
        }
    }
}

/// A held lease, released when it is dropped.
///
/// The lease is the value: holding it in a `let _ = ...` binding drops it at
/// once and holds nothing, so the binding names it. The window it covers is
/// the window the value is alive for.
#[derive(Debug)]
pub struct Lease {
    key: String,
    // The lock lives on this open file, so the field is the lease: closing the
    // file releases the lock, which is why nothing else may hold this handle.
    #[allow(clippy::disallowed_types)] // This crate's own lease handle; see `try_hold`.
    file: std::fs::File,
    // This holder's own record, or nothing when it could not be published; a
    // waiter then names a holder that recorded nothing about itself.
    record: Option<Record>,
    // This hold's entry in the registry of holds by taking thread, withdrawn
    // when the lease drops on whichever thread drops it.
    taken: Taken,
}

/// One hold in [`HELD`]: the thread that took it and the lock file it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Taken {
    thread: ThreadId,
    lock: PathBuf,
}

/// Every hold this process has taken and not yet dropped.
///
/// A lease is not reentrant (see the module documentation), and a second hold
/// on the thread that already holds the lease waits for that thread to let go,
/// which it never does while it waits. Off Linux that is every nested hold, and
/// on Linux it is a nested hold that meets an exclusive waiter, so it shows up
/// as a five-minute wait on the platform whose suites run least often. This
/// registry turns it into an immediate refusal on every platform. A hold is
/// keyed by the thread that took it: a lease moved to another thread keeps
/// that entry until it drops, and a second hold its taker attempts meanwhile
/// is refused as nested.
static HELD: Mutex<Vec<Taken>> = Mutex::new(Vec::new());

/// The registry, whichever case panicked while holding its lock: an entry is
/// pushed or removed in one step, so a poisoned list is still a whole one.
fn held() -> MutexGuard<'static, Vec<Taken>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Lease {
    /// Take an ordinary hold on the lease named `key`, waiting under `budget`
    /// for whoever excludes it.
    ///
    /// An ordinary hold is shared on Linux and exclusive elsewhere; see
    /// [`ORDINARY_HOLDS_SHARE`]. A failure to acquire panics with the wait's
    /// own diagnostic, because a lease is harness scaffolding rather than a
    /// subject: the case that could not take it has asserted nothing yet, and
    /// there is nothing for it to report but the holder it waited on.
    /// [`Lease::try_hold`] is the same acquisition with the failure handed
    /// back.
    pub fn hold(key: &str, budget: Budget) -> Self {
        Self::try_hold(key, budget).unwrap_or_else(|failure| panic!("{failure}"))
    }

    /// Take an exclusive hold on the lease named `key`, waiting under `budget`
    /// for every other holder to let go.
    ///
    /// Exclusive on every platform. It panics on a failure to acquire, as
    /// [`Lease::hold`] does; [`Lease::try_hold_exclusive`] hands it back.
    pub fn hold_exclusive(key: &str, budget: Budget) -> Self {
        Self::try_hold_exclusive(key, budget).unwrap_or_else(|failure| panic!("{failure}"))
    }

    /// Take an ordinary hold on the lease named `key`, handing back the wait
    /// that failed.
    ///
    /// The probe is one non-blocking attempt at the turnstile and the lock, so
    /// it costs a few syscalls whatever the machine is doing, and a pending
    /// observation names the record the oldest holder wrote about itself.
    ///
    /// **Two bounds end this wait, and the one that ends it says which.**
    /// `budget`'s work bound is the wall on the whole acquisition; a failure
    /// that names it is a queue that kept moving for that long.
    /// [`HOLDER_PATIENCE`] is the per-holder bound, re-armed every time the
    /// oldest record names different hands than the last look and held against
    /// a lower bound on how long the waiter saw one record unchanged, and a
    /// failure that names it is one holder that stopped letting go. Both come
    /// back as the same [`WaitFailure`] shape, carrying the bound that was
    /// passed and the holder that was there when it went.
    pub fn try_hold(key: &str, budget: Budget) -> Result<Self, WaitFailure> {
        Self::try_hold_under(key, Mode::ORDINARY, budget, Patience::Standing)
    }

    /// Take an exclusive hold on the lease named `key`, handing back the wait
    /// that failed.
    ///
    /// The waiter stands in the lease's turnstile while it waits, so no new
    /// ordinary holder lands ahead of it, and the bounds are
    /// [`Lease::try_hold`]'s.
    pub fn try_hold_exclusive(key: &str, budget: Budget) -> Result<Self, WaitFailure> {
        Self::try_hold_under(key, Mode::Exclusive, budget, Patience::Standing)
    }

    /// The acquisition, with the per-holder bound named rather than assumed.
    ///
    /// The bound is a parameter because it is the thing worth pinning and five
    /// minutes is longer than a case may run. [`Patience`] is what keeps that
    /// from being a way to run production under some other bound: the only
    /// bound nameable outside this module's tests is the constant. Nothing else
    /// about the acquisition moves with it — the failure a spent patience
    /// raises carries whatever bound spent it, which is what makes the two
    /// bounds tell themselves apart in the diagnostic.
    fn try_hold_under(
        key: &str,
        mode: Mode,
        budget: Budget,
        patience: Patience,
    ) -> Result<Self, WaitFailure> {
        Self::try_hold_noting(key, mode, budget, patience, |line| eprintln!("{line}"))
    }

    /// The acquisition, with the waiter's two notices handed to `note`.
    ///
    /// A waiter that finds the lease held says once who holds it, using the
    /// records the failure messages already read, and says when it acquires
    /// the lease how long it waited. A hold that finds the lease free says
    /// nothing, so uncontended runs stay quiet. The notices are why a caller
    /// whose own deadline counts this queue time is not left with an empty
    /// stderr when a long holder ends it. No bound moves with them.
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // The lease is this crate's own machine-local state, and a file lock is what makes it cross-process.
    fn try_hold_noting(
        key: &str,
        mode: Mode,
        budget: Budget,
        patience: Patience,
        mut note: impl FnMut(&str),
    ) -> Result<Self, WaitFailure> {
        let patience = patience.bound();
        let root = root();
        let files = LeaseFiles::under(&root, key);
        let taken = Taken {
            thread: thread::current().id(),
            lock: files.lock.clone(),
        };
        // Refused before any wait: a nested hold would only ever be waiting
        // for the thread that is waiting for it.
        let nested = held().contains(&taken);
        assert!(
            !nested,
            "the {key} lease is not reentrant: this thread already holds it, so a second hold \
             here would wait for itself. Hold the lease once per case and pass what the first \
             hold handed back to whatever needs it."
        );
        std::fs::create_dir_all(&files.holders).unwrap_or_else(|error| {
            panic!("the lease directory {}: {error}", files.holders.display())
        });
        let open = |path: &Path| {
            std::fs::OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(path)
                .unwrap_or_else(|error| panic!("the lease file {}: {error}", path.display()))
        };
        let file = open(&files.lock);
        // Opened per acquisition, so it is this waiter's own open file
        // description, and dropped at the end of this function: an exclusive
        // waiter stands in it only while it waits.
        let turnstile = open(&files.turnstile);
        let attempt = |outcome: Result<(), TryLockError>, path: &Path| match outcome {
            Ok(()) => true,
            Err(TryLockError::WouldBlock) => false,
            Err(TryLockError::Error(error)) => {
                panic!("locking the lease file {}: {error}", path.display())
            }
        };

        let what = format!("the {key} lease");
        let started = Instant::now();
        let mut probes = 0usize;
        let mut looks = Unmoved::default();
        let mut queued = false;
        let mut in_turnstile = false;

        wait_until(&what, budget, || {
            probes += 1;
            // Where this look stopped: at the turnstile, behind an exclusive
            // waiter, or at the lock itself.
            let (landed, at_turnstile) = match mode {
                Mode::Exclusive => {
                    if !in_turnstile {
                        in_turnstile = attempt(turnstile.try_lock(), &files.turnstile);
                    }
                    (
                        in_turnstile && attempt(file.try_lock(), &files.lock),
                        !in_turnstile,
                    )
                }
                Mode::Shared => {
                    if attempt(turnstile.try_lock_shared(), &files.turnstile) {
                        let landed = attempt(file.try_lock_shared(), &files.lock);
                        // Let go before the records are read below, so a
                        // refused look never keeps an exclusive waiter out of
                        // the turnstile while it reads a directory. The cost is
                        // that the try and the read are not one step: a waiter
                        // stalled between them across a whole hand-over reads
                        // no record and no hold in the turnstile for that one
                        // look. The module documentation accepts that window.
                        let _ = turnstile.unlock();
                        (landed, false)
                    } else {
                        (false, true)
                    }
                }
            };
            if landed {
                return Observed::Met(Ok(()));
            }
            let mut beside = 0usize;
            let (record, unmoved) = looks.look(|| {
                let standing = standing(&files.holders);
                beside = standing.beside;
                standing.oldest
            });
            let behind = behind(&record, beside, at_turnstile);
            if !queued {
                queued = true;
                note(&format!("waiting for the {key} lease, held by {behind}"));
            }
            if unmoved >= patience {
                Observed::Met(Err(WaitFailure {
                    what: what.clone(),
                    kind: FailureKind::Elapsed,
                    budget: Budget::new(patience, budget.probe()),
                    elapsed: started.elapsed(),
                    probes,
                    last_state: format!(
                        "held by {behind}; the oldest has neither let go nor changed hands in \
                         {unmoved:?}"
                    ),
                }))
            } else {
                Observed::pending(format!("held by {behind}; the oldest for {unmoved:?}"))
            }
        })??;
        // The record is published before the turnstile is let go. An ordinary
        // look that begins while an exclusive hold is landing therefore still
        // stops at the turnstile, so it never reads a taken lease that has
        // neither a record nor a hold waiting ahead to name. A look that began
        // before the landing and stalled across it can; see the unlock above.
        let record = Record::publish(&files.holders, key, mode);
        drop(turnstile);
        held().push(taken.clone());

        if queued {
            note(&format!(
                "acquired the {key} lease; waited {:?}",
                started.elapsed()
            ));
        }
        Ok(Lease {
            key: key.to_owned(),
            file,
            record,
            taken,
        })
    }

    /// The key this lease was taken under.
    pub fn key(&self) -> &str {
        &self.key
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // The record goes before the lock does. A record left standing after
        // its writer let go names a process that no longer holds anything, and
        // the next waiter to read it would name that dead pid as the holder it
        // is queued behind.
        if let Some(record) = self.record.take() {
            record.withdraw();
        }
        // Closing the file would release the lock on its own; unlocking first
        // says so where a reader is looking for the release.
        let _ = self.file.unlock();
        // After the unlock, so a refusal never names a hold already let go.
        let mut held = held();
        if let Some(at) = held.iter().position(|entry| *entry == self.taken) {
            held.swap_remove(at);
        }
    }
}

/// How a waiter names what it is queued behind.
///
/// The oldest record is the holder; the count beside it and the turnstile are
/// context. Only the oldest record is what the look tracker compares, so
/// younger holders leaving or arriving do not re-arm the patience on a stuck
/// one; [`HOLDER_PATIENCE`] says when a waiter sees each.
fn behind(oldest: &str, beside: usize, at_turnstile: bool) -> String {
    let mut named = oldest.to_owned();
    if beside > 0 {
        named.push_str(&format!(", with {beside} more holding beside it"));
    }
    if at_turnstile {
        named.push_str(", and an exclusive hold waiting ahead in the turnstile");
    }
    named
}

/// How long the holder record one acquisition keeps reading has stood
/// unchanged, read as a lower bound.
///
/// **A look is one read of the record between two clock readings, and the span
/// is taken between the two that cannot overstate it**: from the reading after
/// the first look that saw this record to the reading before the look that sees
/// it now. Both reads saw the record, so it stood at least that long however
/// long either look was descheduled around its read. The other pair is the one
/// that overstates — a look that reads the record, is not scheduled, and only
/// then reads the clock charges the holder for time the waiter spent off the
/// processor, and a queue changing hands on a starved runner is named as a
/// holder that stopped. A holder that really stands still is still named at the
/// patience, at most one look later than the clock alone would name it.
///
/// **What it bounds is one record string, not one holder.** A string that
/// recurs across hand-overs joins those standings into one span: every empty
/// record reads as the same placeholder, whether no holder recorded anything,
/// one died recording nothing, or one failed to write its record, and a process
/// that holds the lease twice in the same second writes the same record both
/// times. So a run of consecutive looks that each land on such a string,
/// spanning the patience, names a queue that did move. The placeholder is not
/// made to re-arm all the same, because then a holder that died recording
/// nothing would never be named at all.
///
/// The look reads the clock and the record in one place, [`Unmoved::look`], so
/// no call site can order them the other way.
#[derive(Debug, Default)]
struct Unmoved {
    // The record the last look read, and the clock reading after the first look
    // that read it. Both move together, and only when the record changes.
    standing: Option<(String, Instant)>,
}

impl Unmoved {
    /// Take one look through `read`, handing back the record it read and the
    /// span the waiter has seen that record unchanged for, at least.
    fn look(&mut self, read: impl FnOnce() -> String) -> (String, Duration) {
        let before = Instant::now();
        let record = read();
        let after = Instant::now();
        let unmoved = self.charge(&record, before, after);
        (record, unmoved)
    }

    /// The arithmetic of one look: `record` was read after `before` and ahead
    /// of `after`.
    fn charge(&mut self, record: &str, before: Instant, after: Instant) -> Duration {
        match &self.standing {
            Some((named, since)) if named == record => before.saturating_duration_since(*since),
            _ => {
                self.standing = Some((record.to_owned(), after));
                Duration::ZERO
            }
        }
    }
}

/// One holder's record of itself: a file in the lease's holders directory that
/// the holder keeps locked for as long as it holds.
///
/// The lock is what tells a live record from a dead one. A holder that dies
/// releases it with every other lock it had, so a record a reader can lock is
/// one nobody is holding behind, and the reader removes it.
#[derive(Debug)]
struct Record {
    path: PathBuf,
    // Locked exclusively for the record's life; see the type.
    #[allow(clippy::disallowed_types)] // This crate's own lease record; see `try_hold`.
    file: std::fs::File,
}

impl Record {
    /// Write and publish this holder's record, or publish nothing when it
    /// cannot be written.
    ///
    /// The file is made and locked under a name readers do not list, and only
    /// renamed to its listed name once it is locked: a reader that could see
    /// it before the lock would read a live holder as a dead one and remove
    /// it. A holder killed between those two steps leaves an unlisted file
    /// behind, which no reader names. The listed name begins with the time it
    /// was taken, zero-padded, so names sort oldest first.
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // This crate's own lease record; see `try_hold`.
    fn publish(holders: &Path, key: &str, mode: Mode) -> Option<Record> {
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let taken = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let stem = format!(
            "{:020}-{}-{}",
            taken.as_nanos(),
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        );
        let unlisted = holders.join(format!(".{stem}.unlisted"));
        let path = holders.join(format!("{stem}.holder"));
        let file = std::fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&unlisted)
            .ok()?;
        let listed = file.try_lock().is_ok() && {
            record_holder(&file, key, mode, write_record);
            std::fs::rename(&unlisted, &path).is_ok()
        };
        if listed {
            Some(Record { path, file })
        } else {
            let _ = std::fs::remove_file(&unlisted);
            None
        }
    }

    /// Take the record down, and only then let go of its lock.
    #[allow(clippy::disallowed_methods)] // This crate's own lease record; see `try_hold`.
    fn withdraw(self) {
        let _ = std::fs::remove_file(&self.path);
        drop(self.file);
    }
}

/// Write who holds the lease, for whoever is waiting on it, putting the line
/// down through `write`.
///
/// The record is diagnostic only: a waiter may read it while the holder writes
/// it, so a torn read is possible and costs a confusing line in a failure that
/// was going to name the wait's own bound anyway. What it buys is a timeout
/// that names a process a reader can go look at.
///
/// **A write that fails clears the record instead of leaving a partial one.**
/// The failure a swallowed error could otherwise cause is not a missing record
/// but a wrong one, and an empty record reads as the holder that recorded
/// nothing about itself, which is true.
///
/// That arm is why the write is a parameter: it is the arm worth pinning, and a
/// filesystem does not fail on request. The acquisition passes
/// [`write_record`]; the case over the failure arm passes a write that returns
/// an error. What follows the error is here, so it is the same clearing either
/// caller gets.
#[allow(clippy::disallowed_types)] // This crate's own lease handle; see `try_hold`.
fn record_holder(
    file: &std::fs::File,
    key: &str,
    mode: Mode,
    write: impl FnOnce(&std::fs::File, &str) -> std::io::Result<()>,
) {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    let record = format!(
        "pid {} holding {key} {} since unix {since}",
        std::process::id(),
        mode.word()
    );
    if write(file, &record).is_err() {
        clear_record(file);
    }
}

/// Replace the file's contents with `record`.
#[allow(clippy::disallowed_types)] // This crate's own lease handle; see `try_hold`.
fn write_record(mut file: &std::fs::File, record: &str) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(0))?;
    file.write_all(record.as_bytes())?;
    file.set_len(record.len() as u64)
}

/// Leave the record saying nothing about who holds the lease.
///
/// It is the fallback for a record that could not be written: the honest
/// answer is that nobody has recorded anything, and [`standing`] renders an
/// empty record as exactly that.
#[allow(clippy::disallowed_types)] // This crate's own lease handle; see `try_hold`.
fn clear_record(file: &std::fs::File) {
    let _ = file.set_len(0);
}

/// What a waiter reads as the placeholder for a holder with no record.
const UNRECORDED: &str = "a holder that recorded nothing about itself";

/// The holders a waiter is behind, as their records name them.
#[derive(Debug, PartialEq, Eq)]
struct Standing {
    /// The oldest live holder's record, or [`UNRECORDED`] when no live holder
    /// has one.
    oldest: String,
    /// How many live records stand beside the oldest.
    beside: usize,
}

/// Read the live records under a lease's holders directory, for a wait that
/// is pending.
///
/// A record whose file this read can lock is one whose holder is gone, and it
/// is removed here rather than named.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Reading this crate's own lease records; see `try_hold`.
fn standing(holders: &Path) -> Standing {
    let mut listed: Vec<PathBuf> = std::fs::read_dir(holders)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| {
                    path.extension()
                        .is_some_and(|extension| extension == "holder")
                })
                .collect()
        })
        .unwrap_or_default();
    listed.sort();
    let mut live = listed.iter().filter_map(|path| {
        let mut file = std::fs::OpenOptions::new().read(true).open(path).ok()?;
        match file.try_lock_shared() {
            Ok(()) => {
                let _ = std::fs::remove_file(path);
                None
            }
            Err(TryLockError::WouldBlock) => {
                let mut record = String::new();
                let read = file.read_to_string(&mut record);
                Some(match read {
                    Ok(_) if !record.trim().is_empty() => record.trim().to_owned(),
                    _ => UNRECORDED.to_owned(),
                })
            }
            Err(TryLockError::Error(_)) => None,
        }
    });
    let oldest = live.next().unwrap_or_else(|| UNRECORDED.to_owned());
    Standing {
        oldest,
        beside: live.count(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    #[cfg(target_os = "linux")]
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    use super::*;

    struct PrivateKey(String);

    impl PrivateKey {
        fn new(label: &str) -> Self {
            PrivateKey(format!("test-{label}-{}", std::process::id()))
        }

        fn as_str(&self) -> &str {
            &self.0
        }

        fn files(&self) -> LeaseFiles {
            LeaseFiles::under(&root(), &self.0)
        }
    }

    impl Drop for PrivateKey {
        #[allow(clippy::disallowed_methods)]
        fn drop(&mut self) {
            let files = self.files();
            let _ = std::fs::remove_file(files.lock);
            let _ = std::fs::remove_file(files.turnstile);
            let _ = std::fs::remove_dir_all(files.holders);
        }
    }

    fn budget() -> Budget {
        Budget::new(Duration::from_secs(10), Duration::from_millis(500))
    }

    fn brief() -> Budget {
        Budget::new(Duration::from_millis(50), Duration::from_millis(500))
    }

    type Take = (&'static str, fn(&str, Budget) -> Lease);
    const ORDINARY: Take = ("an ordinary hold", Lease::hold);
    const EXCLUSIVE: Take = ("an exclusive hold", Lease::hold_exclusive);

    fn waits_for_the_first((first_kind, first): Take, (second_kind, second): Take, label: &str) {
        let private = PrivateKey::new(label);
        let key = private.as_str().to_owned();
        let held = Arc::new(AtomicBool::new(false));
        let released = Arc::new(AtomicBool::new(false));

        let holder = {
            let (key, held, released) = (key.clone(), Arc::clone(&held), Arc::clone(&released));
            thread::spawn(move || {
                let lease = first(&key, budget());
                held.store(true, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(80));
                released.store(true, Ordering::SeqCst);
                drop(lease);
            })
        };

        wait_until("the first hold", budget(), || {
            if held.load(Ordering::SeqCst) {
                Observed::Met(())
            } else {
                Observed::pending("the first hold has not landed")
            }
        })
        .unwrap_or_else(|failure| panic!("{failure}"));

        let lease = second(&key, budget());
        assert!(
            released.load(Ordering::SeqCst),
            "{second_kind} landed while {first_kind} was still holding the lease"
        );
        assert_eq!(lease.key(), key);
        drop(lease);
        holder.join().expect("the first holder");
    }

    #[test]
    fn exclusive_and_ordinary_exclusion_and_key_independence() {
        waits_for_the_first(EXCLUSIVE, EXCLUSIVE, "exclusive-exclusive");
        waits_for_the_first(ORDINARY, EXCLUSIVE, "ordinary-exclusive");
        waits_for_the_first(EXCLUSIVE, ORDINARY, "exclusive-ordinary");

        #[cfg(not(target_os = "linux"))]
        {
            const { assert!(!ORDINARY_HOLDS_SHARE) };
            waits_for_the_first(ORDINARY, ORDINARY, "ordinary-ordinary");
        }
        #[cfg(target_os = "linux")]
        {
            const { assert!(ORDINARY_HOLDS_SHARE) };
            // The second hold is another thread's, as two sharing cases are:
            // a second hold on the holding thread is refused as reentrant.
            let key = PrivateKey::new("overlap");
            let first = Lease::hold(key.as_str(), budget());
            let shared = key.as_str().to_owned();
            thread::spawn(move || {
                drop(Lease::try_hold(&shared, brief()).expect("shared hold"));
            })
            .join()
            .expect("the second holder");
            drop(first);
        }

        let (one, two) = (PrivateKey::new("one"), PrivateKey::new("two"));
        let watcher = Lease::hold_exclusive(one.as_str(), budget());
        let other = Lease::try_hold_exclusive(two.as_str(), brief()).expect("separate key");
        drop(other);
        drop(watcher);
    }

    /// What a second hold taken on the holding thread panics with.
    fn nested_refusal(first: Take, second: Take, label: &str) -> String {
        let key = PrivateKey::new(label);
        let held = (first.1)(key.as_str(), budget());
        let started = Instant::now();
        let payload = std::panic::catch_unwind(|| (second.1)(key.as_str(), budget()))
            .map(drop)
            .expect_err("a second hold on the holding thread is refused");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{label}: the refusal waited {:?} instead of coming at once",
            started.elapsed()
        );
        drop(held);
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap_or_default()
    }

    #[test]
    fn a_second_hold_on_the_holding_thread_is_refused_at_once() {
        for (first, second, label) in [
            (ORDINARY, ORDINARY, "nested-ordinary-ordinary"),
            (ORDINARY, EXCLUSIVE, "nested-ordinary-exclusive"),
            (EXCLUSIVE, ORDINARY, "nested-exclusive-ordinary"),
            (EXCLUSIVE, EXCLUSIVE, "nested-exclusive-exclusive"),
        ] {
            let message = nested_refusal(first, second, label);
            assert!(
                message.contains("is not reentrant") && message.contains(label),
                "{label} ({} inside {}): {message:?}",
                second.0,
                first.0
            );
        }
    }

    #[test]
    fn a_released_lease_can_be_taken_again_whichever_thread_released_it() {
        let key = PrivateKey::new("retake");
        drop(Lease::hold(key.as_str(), budget()));
        drop(Lease::try_hold_exclusive(key.as_str(), brief()).expect("released on this thread"));

        // A lease moved to another thread and dropped there leaves its taker
        // free to take it again.
        let moved = Lease::hold(key.as_str(), budget());
        thread::spawn(move || drop(moved))
            .join()
            .expect("the releasing thread");
        drop(Lease::try_hold(key.as_str(), brief()).expect("released on another thread"));
    }

    const CHILD_TAKES: &str = "NORN_ISOLATION_CASE_CHILD_TAKES";
    const CHILD_KEY: &str = "NORN_ISOLATION_CASE_CHILD_KEY";

    #[test]
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)]
    fn holds_in_two_processes_share_and_exclude_as_holds_in_one_do() {
        if let Some(takes) = std::env::var_os(CHILD_TAKES) {
            let key = std::env::var(CHILD_KEY).expect("the parent's key");
            let wall = Budget::new(Duration::from_millis(500), Duration::from_millis(500));
            let taken = match takes.to_str() {
                Some("ordinary") => Lease::try_hold(&key, wall),
                Some("exclusive") => Lease::try_hold_exclusive(&key, wall),
                other => panic!("an unknown hold {other:?}"),
            };
            eprintln!(
                "child {}",
                if taken.is_ok() { "landed" } else { "excluded" }
            );
            return;
        }

        let key = PrivateKey::new("processes");
        let child = |takes: &str| -> String {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "isolation::tests::holds_in_two_processes_share_and_exclude_as_holds_in_one_do",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(CHILD_TAKES, takes)
                .env(CHILD_KEY, key.as_str())
                .env(ISOLATION_ROOT, root())
                .output()
                .expect("the child runs");
            let said = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "the child failed: {said}");
            ["child landed", "child excluded"]
                .into_iter()
                .find(|line| said.contains(line))
                .unwrap_or_else(|| panic!("the child said neither: {said}"))
                .to_owned()
        };

        let ordinary = Lease::hold(key.as_str(), budget());
        assert_eq!(
            child("ordinary"),
            if ORDINARY_HOLDS_SHARE {
                "child landed"
            } else {
                "child excluded"
            }
        );
        assert_eq!(child("exclusive"), "child excluded");
        drop(ordinary);

        let exclusive = Lease::hold_exclusive(key.as_str(), budget());
        assert_eq!(child("ordinary"), "child excluded");
        drop(exclusive);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_stream_of_ordinary_holders_does_not_keep_an_exclusive_waiter_out() {
        let key = PrivateKey::new("stream");
        let stop = Arc::new(AtomicBool::new(false));
        let live = Arc::new(AtomicUsize::new(0));
        let landed = Arc::new(AtomicUsize::new(0));
        let stream: Vec<_> = (0..4u64)
            .map(|nth| {
                let (key, stop, live, landed) = (
                    key.as_str().to_owned(),
                    Arc::clone(&stop),
                    Arc::clone(&live),
                    Arc::clone(&landed),
                );
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(10 * nth));
                    while !stop.load(Ordering::SeqCst) {
                        let lease = Lease::hold(&key, budget());
                        live.fetch_add(1, Ordering::SeqCst);
                        landed.fetch_add(1, Ordering::SeqCst);
                        thread::sleep(Duration::from_millis(25));
                        live.fetch_sub(1, Ordering::SeqCst);
                        drop(lease);
                    }
                })
            })
            .collect();

        wait_until("the stream to be running", budget(), || {
            if landed.load(Ordering::SeqCst) >= 6 {
                Observed::Met(())
            } else {
                Observed::pending("the stream has not got going")
            }
        })
        .unwrap();

        let wall = Budget::new(Duration::from_secs(5), Duration::from_millis(500));
        let exclusive = Lease::try_hold_exclusive(key.as_str(), wall);
        let beside = live.load(Ordering::SeqCst);
        let outcome = exclusive.map(drop);
        stop.store(true, Ordering::SeqCst);
        for holder in stream {
            holder.join().unwrap();
        }
        outcome.expect("exclusive waiter must not be starved");
        assert_eq!(beside, 0);
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn holder_records_clear_on_release_reap_dead_records_and_report_oldest() {
        // Release withdraws record; dead record is reaped rather than named.
        let key = PrivateKey::new("records");
        let holders = key.files().holders;
        let occupier = Lease::hold_exclusive(key.as_str(), budget());
        let dead = holders.join(format!("{:020}-1-0.holder", 0));
        std::fs::write(&dead, "pid 1 holding a lease exclusively since unix 0").unwrap();

        let read = standing(&holders);
        assert!(read.oldest.contains(&format!("pid {}", std::process::id())) && read.beside == 0);
        assert!(!std::fs::exists(&dead).unwrap());

        // A failed record write clears the record rather than leaving stale bytes.
        let record = occupier.record.as_ref().expect("a published record");
        record_holder(&record.file, key.as_str(), Mode::Exclusive, |_, _| {
            Err(std::io::Error::other("write failed"))
        });
        assert_eq!(standing(&holders).oldest, UNRECORDED);
        assert_eq!(record.file.metadata().unwrap().len(), 0);
        drop(occupier);
        assert_eq!(
            standing(&holders),
            Standing {
                oldest: UNRECORDED.to_owned(),
                beside: 0
            }
        );

        #[cfg(target_os = "linux")]
        {
            let multi = PrivateKey::new("several");
            let holders = multi.files().holders;
            let first = Lease::hold(multi.as_str(), budget());
            // Taken on another thread and handed back: a second hold on the
            // thread holding the first is refused as reentrant.
            let second =
                thread::scope(|s| s.spawn(|| Lease::hold(multi.as_str(), budget())).join())
                    .expect("the second holder");
            write_record(&first.record.as_ref().unwrap().file, "first holder").unwrap();
            write_record(&second.record.as_ref().unwrap().file, "second holder").unwrap();
            assert_eq!(
                standing(&holders),
                Standing {
                    oldest: "first holder".to_owned(),
                    beside: 1
                }
            );
            drop(first);
            assert_eq!(
                standing(&holders),
                Standing {
                    oldest: "second holder".to_owned(),
                    beside: 0
                }
            );
            drop(second);
        }
    }

    #[test]
    fn patience_wall_notices_and_unmoved_clock_arithmetic() {
        // Wall-bounded failure names the holding pid and lease key.
        let key = PrivateKey::new("patience");
        // The waits run on another thread, as a sibling case's would: a second
        // hold on the occupying thread is refused as reentrant before it waits.
        let occupier = Lease::hold_exclusive(key.as_str(), budget());
        let contested = |take: &(dyn Fn() -> Result<Lease, WaitFailure> + Sync)| {
            thread::scope(|s| s.spawn(|| take().map(drop)).join()).expect("the contesting thread")
        };
        let wall_fail = contested(&|| Lease::try_hold(key.as_str(), brief())).unwrap_err();
        assert_eq!(wall_fail.budget.work(), brief().work());
        assert!(
            wall_fail
                .to_string()
                .contains(&format!("pid {}", std::process::id()))
        );
        assert!(wall_fail.to_string().contains(key.as_str()));

        // A holder that never moves ends at the patience bound rather than the wider wall.
        let patience = Duration::from_millis(120);
        let wide_wall = Budget::new(Duration::from_secs(10), Duration::from_millis(500));
        let patience_fail = contested(&|| {
            Lease::try_hold_under(
                key.as_str(),
                Mode::ORDINARY,
                wide_wall,
                Patience::Of(patience),
            )
        })
        .unwrap_err();
        assert_eq!(patience_fail.budget.work(), patience);
        assert!(
            patience_fail
                .last_state
                .contains("neither let go nor changed hands")
        );
        drop(occupier);

        // Waiter emits waiting and acquired notices; uncontended hold emits none.
        let noted = PrivateKey::new("noted");
        let notes = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = |notes: &Arc<std::sync::Mutex<Vec<String>>>| {
            let notes = Arc::clone(notes);
            move |line: &str| notes.lock().unwrap().push(line.to_owned())
        };
        let free = Lease::try_hold_noting(
            noted.as_str(),
            Mode::Exclusive,
            budget(),
            Patience::Standing,
            sink(&notes),
        )
        .unwrap();
        assert!(notes.lock().unwrap().is_empty());
        let waiter = {
            let (name, notes) = (noted.as_str().to_owned(), Arc::clone(&notes));
            thread::spawn(move || {
                drop(
                    Lease::try_hold_noting(
                        &name,
                        Mode::ORDINARY,
                        budget(),
                        Patience::Standing,
                        sink(&notes),
                    )
                    .unwrap(),
                );
            })
        };
        wait_until("waiter notice", budget(), || {
            if notes.lock().unwrap().is_empty() {
                Observed::pending("no notice yet")
            } else {
                Observed::Met(())
            }
        })
        .unwrap();
        drop(free);
        waiter.join().unwrap();
        let all = notes.lock().unwrap();
        assert_eq!(all.len(), 2);
        assert!(all[0].contains("waiting for") && all[1].contains("acquired"));

        // Unmoved::charge counts only the span both looks observed, re-arming on new holder.
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let mut unmoved = Unmoved::default();
        assert_eq!(unmoved.charge("pid 1", at(0), at(400)), Duration::ZERO);
        assert_eq!(
            unmoved.charge("pid 1", at(700), at(1_300)),
            Duration::from_millis(300)
        );
        assert_eq!(
            unmoved.charge("pid 2", at(1_400), at(1_401)),
            Duration::ZERO
        );
        assert_eq!(
            unmoved.charge("pid 2", at(1_901), at(1_902)),
            Duration::from_millis(500)
        );
    }

    #[test]
    fn acquisition_budget_and_lease_root_derivation() {
        let hold_window = Budget::new(Duration::from_secs(15), Duration::from_millis(250));
        let acquisition = acquisition_budget(hold_window);
        assert!(acquisition.work() <= ACQUISITION_WALL);
        assert!(ACQUISITION_WALL < MEMORY_JOB_WALL);
        assert!(HOLDER_PATIENCE < acquisition.work());

        let brief_hold = Budget::new(Duration::from_secs(1), Duration::from_millis(250));
        assert_eq!(
            acquisition_budget(brief_hold).work(),
            Duration::from_secs(1) * QUEUED_HOLDERS
        );

        let derived = root();
        assert!(
            derived.starts_with(std::env::temp_dir()) || std::env::var_os(ISOLATION_ROOT).is_some()
        );
        let files = LeaseFiles::under(Path::new("/somewhere"), REAL_WATCHER);
        assert_eq!(
            files.lock,
            Path::new("/somewhere").join(format!("{REAL_WATCHER}.lease"))
        );
        assert_eq!(
            files.turnstile,
            Path::new("/somewhere").join(format!("{REAL_WATCHER}.turnstile"))
        );
        assert_eq!(
            files.holders,
            Path::new("/somewhere").join(format!("{REAL_WATCHER}.holders"))
        );
    }
}
