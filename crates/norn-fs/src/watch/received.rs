//! Proof that the watcher has received every change made so far.
//!
//! What the watcher holds says nothing of a change on its way to it. To know
//! how far it has received, Norn makes a change of its own, a **marker**: an
//! empty hidden file in the vault's root. What its report proves is the
//! backend's to say:
//!
//! - **inotify** queues one watcher's reports in the order the changes were
//!   made, so every earlier one has been received with the marker's.
//! - **A poll** visits its paths, and reports the removals it finds, in no
//!   order, so the proof is the end of a scan that began after the call. The
//!   marker is no part of that proof. It only says that some scan since it was
//!   made has read the root.
//! - **FSEvents** reports a path that changed twice once, at its later change,
//!   so the report of a note saved before the marker and again after it can
//!   follow the marker's. What the system holds back goes out together, so the
//!   end of the delivery with the marker is waited for, and then the same for
//!   the marker's removal, which the system reports later still.
//!
//! **The marker is no change of the vault.** Its name leads with a dot, so the
//! watcher records nothing for it, and no walk yields it as a document.
//!
//! **A marker is made and removed through one open folder**, whose identity is
//! that of the root the watch covers. A folder that took the root's place gets
//! no file from Norn and loses none.

use std::ffi::OsStr;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use notify::event::EventKind;
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, fstat, openat, statat, unlinkat};
use rustix::io::Errno;

use super::{
    Condvar, RootAnchor, State, Subscription, SubscriptionState, WatchError, record_terminal,
};
use crate::hash::ContentHash;
use crate::identity::{Identity, identity_of_stat};
use crate::open::directory_flags;
use crate::shadow::{SHADOW_AGE_THRESHOLD, Swept};

/// What every marker's name begins with.
const MARKER_PREFIX: &str = ".norn-received-";

/// How many names one call tries before the root is taken to accept none.
const NAME_ATTEMPTS: usize = 16;

/// How often a blocked wait looks at what no report wakes it for: whether its
/// caller still wants it, and whether the root still stands.
#[cfg(any(test, feature = "induced-failure"))]
const RECHECK: Duration = Duration::from_millis(50);

/// Why [`Subscription::receiving`] could not say that every change so far has
/// been received.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Unreceived {
    /// The coverage is gone: the watcher failed, or another directory or none
    /// stands at the root. The subscription cannot be used after it.
    Lost(WatchError),
    /// The vault's root stands, and could not be opened or takes no new file,
    /// for the reason given.
    NoMarker(String),
    /// The time ran out.
    Late,
}

/// What a backend's report of a marker proves.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Order {
    /// Reports come in the order the changes were made.
    Kept,
    /// A report is in order only against the other deliveries.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    WithinDeliveries,
    /// Only the end of a scan says what it has reported.
    Scans,
}

/// One marker a call waits for.
pub(super) struct Mark {
    path: PathBuf,
    /// A scan proves nothing unless it began after this.
    since: Instant,
    /// Whether the report waited for is that of the marker's removal.
    removal: bool,
    reported: bool,
    received: bool,
}

#[cfg(test)]
impl Mark {
    pub(super) fn at(path: &Path, since: Instant, removal: bool) -> Self {
        Mark {
            path: path.to_owned(),
            since,
            removal,
            reported: false,
            received: false,
        }
    }

    pub(super) fn is_received(&self) -> bool {
        self.received
    }
}

impl State {
    /// Note a report at `path`, where a marker is waited for there.
    pub(super) fn note_marker(&mut self, path: &Path, kind: EventKind) {
        let mut received = false;
        for mark in &mut self.marks {
            // One that a stopped process left can have had this name, and its
            // removal says nothing of a marker still to appear.
            if mark.path == path && mark.removal == kind.is_remove() {
                mark.reported = true;
                mark.received |= self.order == Order::Kept;
                received |= mark.received;
            }
        }
        if received {
            self.tell_waits();
        }
    }

    /// Have whoever waits for a marker look again.
    pub(super) fn tell_waits(&self) {
        self.handoff.notify_all();
        if !self.marks.is_empty()
            && let Some(waker) = &self.batch_waker
        {
            waker.wake_by_ref();
        }
    }

    /// Note that reports were lost, a marker's perhaps among them. Whoever takes
    /// that in reads the whole vault again, later than any change before it.
    pub(super) fn note_lost_reports(&mut self) {
        for mark in &mut self.marks {
            mark.reported = true;
            mark.received |= self.order == Order::Kept;
        }
        self.tell_waits();
    }

    /// Note the end of a delivery, or of the scan that began at `began`.
    pub(super) fn note_end(&mut self, began: Option<Instant>) {
        let mut received = false;
        for mark in &mut self.marks {
            mark.received |= mark.reported && began.is_none_or(|began| began > mark.since);
            received |= mark.received;
        }
        if received {
            self.tell_waits();
        }
    }

    /// Why no report will come any more. The recorded cause survives stream
    /// delivery and can precede control publication.
    fn ended(&self, control: &Mutex<SubscriptionState>) -> Option<WatchError> {
        if let Some(error) = &self.terminal {
            return Some(error.clone());
        }
        if !(self.unsubscribed || self.coalescer_died) {
            return None;
        }
        match &*control.lock().unwrap_or_else(PoisonError::into_inner) {
            SubscriptionState::Terminal(error) => Some(error.clone()),
            _ => Some(WatchError::Backend("watcher stopped".into())),
        }
    }
}

impl Subscription {
    /// Begin to wait until the watcher has received every change made to the
    /// vault, and to its schema, before this call. Once the wait has ended well,
    /// [`Subscription::take_observed`] and [`Subscription::try_recv`] hold them
    /// all.
    ///
    /// The wait lasts no longer than `within`. It takes no thread: the caller
    /// polls it, and the waker of [`Subscription::set_batch_waker`] is called
    /// when a report lets it go on. **It says nothing of a change the operating
    /// system does not report**, such as one made to a shared folder by another
    /// machine.
    pub fn receiving(&self, within: Duration) -> Result<Receiving, Unreceived> {
        Receiving::begin(&self.state, &self.control, &self.root_anchor, within)
    }

    /// Block on [`Subscription::receiving`]. It ends as late once `stopped` says
    /// so.
    #[cfg(any(test, feature = "induced-failure"))]
    pub fn receive_all(
        &self,
        within: Duration,
        stopped: &dyn Fn() -> bool,
    ) -> Result<(), Unreceived> {
        self.receiving(within)?.wait(stopped)
    }
}

/// A wait for everything changed before it began. Its marker goes with it.
pub struct Receiving {
    control: Arc<(Mutex<SubscriptionState>, Condvar)>,
    root: RootAnchor,
    deadline: Instant,
    marker: Marker,
    /// Whether the marker's removal has to be received after the marker.
    removal_to_come: bool,
}

impl Receiving {
    pub(super) fn begin(
        state: &Arc<Mutex<State>>,
        control: &Arc<(Mutex<SubscriptionState>, Condvar)>,
        root: &RootAnchor,
        within: Duration,
    ) -> Result<Self, Unreceived> {
        let since = Instant::now();
        let marker = stands(root)
            .and_then(|()| open_root(root))
            .and_then(|folder| Marker::make(state, root, folder, since))
            .map_err(|unreceived| recorded(state, control, unreceived))?;
        let (order, backend) = {
            let state = lock(state);
            (state.order, state.backend.upgrade())
        };
        if let Some(backend) = backend {
            backend.scan_now();
        }
        Ok(Receiving {
            control: Arc::clone(control),
            root: root.clone(),
            deadline: since + within,
            marker,
            removal_to_come: order == Order::WithinDeliveries,
        })
    }

    /// Whether [`Receiving::poll`] has something to do. This reads what the
    /// watcher holds and no file.
    pub fn is_due(&self) -> bool {
        !matches!(self.marker.is_received(&self.control.0), Ok(false))
            || Instant::now() >= self.deadline
    }

    /// How the wait ended, or `None` while it goes on. This never blocks on the
    /// watcher.
    pub fn poll(&mut self) -> Option<Result<(), Unreceived>> {
        // The root comes first: what a watcher says of one that is gone is only
        // a symptom, and what it received there is no use to anyone.
        let stands = stands(&self.root);
        let unreceived = match (stands, self.marker.is_received(&self.control.0)) {
            (Err(lost @ Unreceived::Lost(_)), _) => lost,
            (_, Err(error)) => Unreceived::Lost(error),
            (_, Ok(true)) if self.removal_to_come => {
                self.removal_to_come = false;
                self.marker.expect_removal();
                return None;
            }
            (_, Ok(true)) => return Some(Ok(())),
            (Err(unreadable), Ok(false)) => unreadable,
            (Ok(()), Ok(false)) if Instant::now() < self.deadline => return None,
            (Ok(()), Ok(false)) => Unreceived::Late,
        };
        Some(Err(recorded(&self.marker.state, &self.control, unreceived)))
    }

    /// Block until the wait ends, or until `stopped`.
    #[cfg(any(test, feature = "induced-failure"))]
    pub fn wait(mut self, stopped: &dyn Fn() -> bool) -> Result<(), Unreceived> {
        loop {
            if let Some(ended) = self.poll() {
                return ended;
            }
            if stopped() {
                return Err(Unreceived::Late);
            }
            let left = self.deadline.saturating_duration_since(Instant::now());
            let state = lock(&self.marker.state);
            if self.marker.stands_received(&state) || state.ended(&self.control.0).is_some() {
                continue;
            }
            let handoff = Arc::clone(&state.handoff);
            drop(
                handoff
                    .wait_timeout(state, left.min(RECHECK))
                    .unwrap_or_else(PoisonError::into_inner),
            );
        }
    }
}

impl std::fmt::Debug for Receiving {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Receiving")
            .field("marker", &self.marker.path)
            .finish_non_exhaustive()
    }
}

/// A loss found here is the whole subscription's, as any other is.
fn recorded(
    state: &Arc<Mutex<State>>,
    control: &Arc<(Mutex<SubscriptionState>, Condvar)>,
    unreceived: Unreceived,
) -> Unreceived {
    let error = match unreceived {
        Unreceived::Lost(error) => error,
        // Making the marker can fail before poll gets to read the watcher.
        // An unreadable root on its own proves no loss.
        Unreceived::NoMarker(_) => match lock(state).ended(&control.0) {
            Some(error) => error,
            None => return unreceived,
        },
        Unreceived::Late => return unreceived,
    };
    Unreceived::Lost(record_terminal(state, control, error))
}

fn lock(state: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the watch still covers the directory at the registered path. Where
/// that cannot be read, as for want of a file descriptor, nothing is lost.
fn stands(root: &RootAnchor) -> Result<(), Unreceived> {
    root.check().map_err(|error| match error {
        WatchError::CoverageLost(_) => Unreceived::Lost(error),
        unreadable => Unreceived::NoMarker(unreadable.to_string()),
    })
}

/// The covered directory, open, where it is still the one the watch covers.
fn open_root(root: &RootAnchor) -> Result<OwnedFd, Unreceived> {
    let gone = || Unreceived::Lost(WatchError::CoverageLost(root.covered.clone()));
    let refused = |errno: Errno| Unreceived::NoMarker(errno.to_string());
    let folder =
        rustix::fs::open(&root.covered, directory_flags(), Mode::empty()).map_err(|errno| {
            match errno {
                Errno::NOENT | Errno::NOTDIR | Errno::LOOP => gone(),
                errno => refused(errno),
            }
        })?;
    if identity_of_stat(&fstat(&folder).map_err(refused)?) == root.identity {
        Ok(folder)
    } else {
        Err(gone())
    }
}

/// A marker made and waited for. Dropping it disarms the wait and removes the
/// marker, on every way out.
struct Marker {
    state: Arc<Mutex<State>>,
    folder: OwnedFd,
    name: String,
    path: PathBuf,
    /// The file this call made, while it stands.
    made: Option<Identity>,
}

impl Marker {
    /// Make a marker in `folder`, armed before it is made so that no report of
    /// it can come unseen.
    fn make(
        state: &Arc<Mutex<State>>,
        root: &RootAnchor,
        folder: OwnedFd,
        since: Instant,
    ) -> Result<Self, Unreceived> {
        let mut marker = Marker {
            state: Arc::clone(state),
            folder,
            name: String::new(),
            path: PathBuf::new(),
            made: None,
        };
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let mut refused = Errno::EXIST;
        for _ in 0..NAME_ATTEMPTS {
            marker.disarm();
            marker.name = marker_name();
            marker.path = root.covered.join(&marker.name);
            lock(state).marks.push(Mark {
                path: marker.path.clone(),
                since,
                removal: false,
                reported: false,
                received: false,
            });
            let mode = Mode::RUSR | Mode::WUSR;
            match openat(&marker.folder, marker.name.as_str(), flags, mode) {
                Ok(file) => {
                    marker.made = fstat(&file).ok().map(|stat| identity_of_stat(&stat));
                    return Ok(marker);
                }
                // A process of an earlier life, or of another machine that
                // shares the vault, had this name.
                Err(Errno::EXIST) => {}
                Err(errno) => {
                    refused = errno;
                    break;
                }
            }
        }
        // A root that was just removed takes no file either, and is no root
        // that refuses one.
        stands(root)?;
        Err(Unreceived::NoMarker(refused.to_string()))
    }

    /// Remove the marker, and wait for that to be reported in place of it.
    fn expect_removal(&mut self) {
        for mark in &mut lock(&self.state).marks {
            if mark.path == self.path {
                mark.removal = true;
                mark.reported = false;
                mark.received = false;
            }
        }
        self.remove();
    }

    /// Whether what is waited for has been received, or why no report will come
    /// any more.
    fn is_received(&self, control: &Mutex<SubscriptionState>) -> Result<bool, WatchError> {
        let state = lock(&self.state);
        match state.ended(control) {
            Some(error) => Err(error),
            None => Ok(self.stands_received(&state)),
        }
    }

    fn stands_received(&self, state: &State) -> bool {
        let mut marks = state.marks.iter();
        marks.any(|mark| mark.path == self.path && mark.received)
    }

    fn disarm(&self) {
        lock(&self.state)
            .marks
            .retain(|mark| mark.path != self.path);
    }

    /// Remove the marker while its name still means the file made here.
    fn remove(&mut self) {
        let Some(made) = self.made.take() else {
            return;
        };
        let name = self.name.as_str();
        if statat(&self.folder, name, AtFlags::SYMLINK_NOFOLLOW)
            .is_ok_and(|stat| identity_of_stat(&stat) == made)
        {
            // One that will not go is what the sweep is for.
            let _ = unlinkat(&self.folder, name, AtFlags::empty());
        }
    }
}

impl Drop for Marker {
    fn drop(&mut self) {
        self.disarm();
        self.remove();
    }
}

/// A marker name nothing in this process has been handed before.
pub(super) fn marker_name() -> String {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    let own = format!("{MARKER_PREFIX}{}-{serial}", std::process::id());
    let sealed = seal(&own);
    format!("{own}-{sealed}")
}

/// The end of the marker name that begins with `own`.
///
/// It is worked out from the rest, so a name anyone else thought of does not
/// carry it, and a leftover marker says by itself who made it.
fn seal(own: &str) -> String {
    ContentHash::of(own.as_bytes()).to_hex()[..16].to_owned()
}

/// Whether `name` is one [`marker_name`] makes.
fn is_marker_name(name: &OsStr) -> bool {
    name.to_str()
        .filter(|name| name.starts_with(MARKER_PREFIX))
        .and_then(|name| name.rsplit_once('-'))
        .is_some_and(|(own, sealed)| seal(own) == sealed)
}

/// Remove the markers a stopped process left in the vault root `root`, whose
/// identity is `identity`.
///
/// **Only a file that Norn made goes**: a regular file with a marker's name,
/// still empty, and older than any wait that could still want it. The age is
/// the shadow sweep's, for the same reason: another host may be waiting now.
pub fn sweep_markers(root: &Path, identity: Identity) -> Swept {
    let mut swept = Swept {
        removed: 0,
        left: 0,
    };
    let Ok(folder) = rustix::fs::open(root, directory_flags(), Mode::empty()) else {
        return swept;
    };
    let same = fstat(&folder).is_ok_and(|stat| identity_of_stat(&stat) == identity);
    let entries = Dir::read_from(&folder).ok().filter(|_| same);
    for entry in entries.into_iter().flatten().flatten() {
        if !is_marker_name(OsStr::from_bytes(entry.file_name().to_bytes())) {
            continue;
        }
        let abandoned =
            statat(&folder, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|stat| {
                FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
                    && stat.st_size == 0
                    && u64::try_from(stat.st_mtime)
                        .ok()
                        .and_then(|at| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(at)))
                        .and_then(|at| SystemTime::now().duration_since(at).ok())
                        .is_some_and(|age| age >= SHADOW_AGE_THRESHOLD)
            });
        if abandoned && unlinkat(&folder, entry.file_name(), AtFlags::empty()).is_ok() {
            swept.removed += 1;
        } else {
            swept.left += 1;
        }
    }
    swept
}
