//! Platform-real filesystem watcher contracts.
//!
//! These cases deliberately assert inclusion rather than exact backend event
//! shapes: over-reporting is safe, while a changed path going missing is not.

#![allow(clippy::disallowed_methods)] // Harness scaffolding simulates editors, sync tools and root loss.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use norn_fs::{
    Batch, CaseSensitivity, OwnWrites, PathNormalizer, RescanScope, Subscription, WatchError,
    watch, watch_polling,
};
use norn_testkit::isolation::{self, Lease};
use norn_testkit::scratch;
use norn_testkit::volume::Volume;
use norn_testkit::wait::{Budget, Observed, wait_until};

/// The wait a case gives coverage to cross its backend synchronization
/// boundary.
///
/// It is this suite's own work bound and not a number of its own: crossing
/// the boundary is one more thing a case here waits for, sized the way every
/// other wait in the target is sized. Reaching it is a boundary that never
/// arrived, which is what a host refuses an attach over.
const SYNCHRONIZATION_DEADLINE: Duration = budget().work();

/// The vault-relative path a collector writes to prove the backend is
/// reporting. Not a Markdown document, and named so a reader of a leftover
/// scratch tree knows what put it there.
const CANARY: &str = "watch-canary";

/// One way to establish coverage: [`watch`] for the native backend,
/// [`watch_polling`] for the poll backend.
type Establish = fn(&Path, &Path, &[&Path]) -> Result<(Subscription, OwnWrites), WatchError>;

const fn budget() -> Budget {
    Budget::new(Duration::from_secs(15), Duration::from_millis(250))
}

/// The bounds on a wait whose look writes a file: the target's work bound, with
/// a ten-second allowance for each look, as the isolation module gives a lease
/// attempt. A write can stall on a slow disk, which says the machine was slow
/// and nothing about the watcher, so one slow look must not end the wait. The
/// look of `comes_to_cover` also waits for the backend to deliver a marker it
/// wrote, so there a slow look can be the watcher's. A look that outlasts the
/// allowance is still a breach of its own.
const fn writing_look_budget() -> Budget {
    Budget::new(budget().work(), Duration::from_secs(10))
}

/// Wait on a look that writes a file and reads what the backend reported of it,
/// under [`writing_look_budget`]. A failure at the work bound names the slowest
/// look beside the wait's own count of looks, so it shows whether the looks
/// were slow or the backend reported nothing across many of them.
fn wait_for_a_write(what: &str, mut look: impl FnMut() -> Observed<()>) {
    let mut slowest = Duration::ZERO;
    wait_until(what, writing_look_budget(), || {
        let started = Instant::now();
        let observed = look();
        slowest = slowest.max(started.elapsed());
        match observed {
            Observed::Pending(state) => {
                Observed::Pending(format!("slowest look {slowest:?}; {state}"))
            }
            met => met,
        }
    })
    .unwrap_or_else(|failure| panic!("{failure}"));
}

/// The bound on taking the real-watcher lease, derived from the window a case
/// here holds it for.
///
/// Every case here takes the lease exclusively: this target states what the
/// platform watcher itself delivers, so no sibling's watcher runs beside one
/// of its own, on Linux either.
///
/// The queue depth and the wall it is capped against are the isolation
/// module's, because they are one machine's and not this target's: the cases
/// queued ahead of one here are mostly in another crate.
fn lease_budget() -> Budget {
    isolation::acquisition_budget(budget())
}

/// A vault root and a schema source outside it, for the length of one case.
///
/// The naming and the removal are [`scratch::Scratch`]'s; what this adds is
/// the two paths a watched entry is established over.
struct Scratch {
    tree: scratch::Scratch,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let tree = scratch::Scratch::new(&format!("norn-fs-watcher-{label}"));
        std::fs::create_dir_all(tree.join("vault")).expect("a vault root");
        std::fs::create_dir_all(tree.join("schema")).expect("a schema directory");
        std::fs::write(tree.join("schema/schema.toml"), b"version = 1\n")
            .expect("an external schema");
        Self { tree }
    }

    fn vault(&self) -> PathBuf {
        self.tree.join("vault")
    }

    fn schema(&self) -> PathBuf {
        self.tree.join("schema/schema.toml")
    }
}

/// Every fact taken off one subscription, accumulated across batches.
///
/// The rescans are kept because they are how the backend reports that a
/// partition's exact path set was lost: [`RescanScope::Vault`] clears the dirty
/// roots of the batch carrying it and no root enters that batch afterwards. A
/// collector that dropped them would read the widening as paths going missing,
/// which is the opposite of what it means.
///
/// That makes a rescan an answer to one question and not the other, and the
/// two questions are separate methods. [`Seen::covers`] asks whether a path
/// was invalidated, which a rescan answers for every path at once.
/// [`Seen::reported`] asks whether the backend delivered an event for the path
/// itself, which a rescan answers for none: it says the path set was lost, so
/// it is precisely the report that carries no per-path fact.
#[derive(Default)]
struct Seen {
    roots: BTreeSet<PathBuf>,
    rescans: BTreeSet<RescanScope>,
    schema_dirty: bool,
    terminal: Option<WatchError>,
}

impl Seen {
    fn add(&mut self, batch: Batch) {
        self.roots.extend(
            batch
                .vault_roots()
                .iter()
                .map(|path| path.as_path().to_owned()),
        );
        self.rescans.extend(batch.rescans().iter().copied());
        self.schema_dirty |= batch.schema_dirty();
    }

    /// Whether some reported invalidation makes `path` invalid: an
    /// invalidation root at or above it, or a [`RescanScope::Vault`] rescan,
    /// which is the widest invalidation the backend has and therefore covers
    /// every vault path.
    fn covers(&self, path: &Path) -> bool {
        self.rescans.contains(&RescanScope::Vault) || self.reported(path)
    }

    /// Whether the backend reported an invalidation root at or above `path` —
    /// a per-path delivery, with no rescan standing in for it.
    ///
    /// This is what readiness asks. A stream that is live reports the path
    /// that changed; a stream the platform has starved reports nothing, and a
    /// rescan admitting that the path set was lost is the one report that
    /// proves neither.
    ///
    /// At-or-above is [`norn_testkit::invalidation::at_or_above`], which is the
    /// workspace's one spelling of it: the host's absorbing waits ask the same
    /// question of the same reports, and the two suites answer it with one
    /// function so that the name means one thing in both.
    fn reported(&self, path: &Path) -> bool {
        self.roots
            .iter()
            .any(|root| norn_testkit::invalidation::at_or_above(root, path))
    }

    /// What the collector has taken so far, for a wait that is about to fail.
    fn state(&self) -> String {
        format!(
            "roots: {:?}; rescans: {:?}; schema_dirty: {}; terminal: {:?}",
            self.roots, self.rescans, self.schema_dirty, self.terminal
        )
    }
}

/// One subscription and everything taken off it so far.
///
/// The subscription hands facts over one settled batch at a time and only to a
/// caller that asks, so the asking happens inside the wait: every probe drains
/// what has settled since the last one and then reads the accumulated state.
/// A batch that arrives while nothing is asking waits in the delivery slot and
/// the coalescer keeps merging behind it, so a probe that runs late sees wider
/// batches rather than fewer facts.
struct Collector {
    subscription: Subscription,
    seen: Seen,
    // The platform serves every watcher on the machine from one service, and
    // the lease, held exclusively, is what keeps this case's watcher the only
    // live one on every platform: this target states what the watcher itself
    // delivers. It is held for as long as the subscription is, so the field
    // outlives nothing and is dropped with it.
    _watcher_lease: Lease,
}

impl Collector {
    /// Watch `vault`, and hand back a collector the backend is already
    /// reporting to, whose coverage state is empty.
    ///
    /// **Coverage is installed before [`watch`] returns; the platform stream
    /// behind it starts reporting a moment later.** A change made in that window
    /// is never reported at all, because what a stream carries is what happened
    /// after it started — so a case that writes the instant `watch` returns is
    /// asserting on facts the backend was never asked for. The collector
    /// therefore writes a canary of its own and waits for it to come back, which
    /// is the one observation that separates a live stream from a slow machine.
    /// The canary is rewritten on every look, so a write that lands in the dead
    /// window costs a retry rather than the whole wait; it stays where it is
    /// afterwards, an extra reported path no case asserts the absence of.
    ///
    /// **Readiness is a per-path report and nothing else.** A
    /// [`RescanScope::Vault`] rescan covers the canary the way it covers every
    /// vault path, and it is the report the backend makes when the platform
    /// lost the path set — so a readiness check that accepted one would call a
    /// stream live on the strength of the one fact that says nothing came
    /// through it, and every later wait would be met by that rescan rather
    /// than by the change the case made.
    fn start(vault: &Path, schema: &Path) -> Self {
        Self::start_over(watch, vault, schema)
    }

    /// The same start, over the backend `establish` selects.
    fn start_over(establish: Establish, vault: &Path, schema: &Path) -> Self {
        let lease = Lease::hold_exclusive(isolation::REAL_WATCHER, lease_budget());
        Self::start_holding(lease, establish, vault, schema)
    }

    /// The same start, under a real-watcher lease the case already holds.
    ///
    /// A case that settles its fixture before attaching runs a platform
    /// watcher of its own to do it, so it takes the lease before settling and
    /// hands the same lease over here: the lease is not reentrant.
    fn start_holding(lease: Lease, establish: Establish, vault: &Path, schema: &Path) -> Self {
        let (subscription, _own_writes) =
            establish(vault, schema, &[]).expect("watch coverage is active");
        let mut collector = Self::adopt(subscription, lease);
        let canary = vault.join(CANARY);
        wait_for_a_write("the backend to report a canary write", || {
            std::fs::write(&canary, b"canary\n").expect("the canary write");
            collector.drain();
            if collector.seen.reported(Path::new(CANARY)) {
                Observed::Met(())
            } else {
                Observed::Pending(format!(
                    "the backend reported no event for the canary itself; {}",
                    collector.seen.state()
                ))
            }
        });
        // The canary proves the stream is live and nothing else, so the case
        // starts from empty coverage: the canary's own root is not the case's
        // action, and neither is anything settling coverage reported beside
        // it. The rescans go with them, and that is the same rule the case's
        // own collection obeys from the other side. A rescan says the path set
        // was lost, and the paths it was lost for are the ones that predate
        // this line — the case has made no change yet, so there is nothing
        // here for it to widen. A rescan arriving during the collection below
        // is kept, because there it widens the very changes the case made.
        // A terminal error survives the reset: it is the last fact the
        // subscription carries, and a case waiting for one still has to see it.
        let terminal = collector.seen.terminal.take();
        collector.seen = Seen {
            terminal,
            ..Seen::default()
        };
        collector
    }

    /// Collect from a subscription the case already holds, with the lease that
    /// was taken before it.
    ///
    /// A case that builds its own subscription is one asserting something
    /// about establishing coverage, so it takes the lease first and hands both
    /// over together — the collector is what holds them for the same window.
    fn adopt(subscription: Subscription, lease: Lease) -> Self {
        Self {
            subscription,
            seen: Seen::default(),
            _watcher_lease: lease,
        }
    }

    /// Take every settled batch the subscription is holding, and stop at the
    /// first terminal error — which is the last thing it ever reports.
    fn drain(&mut self) {
        while self.seen.terminal.is_none() {
            match self.subscription.try_recv() {
                Ok(Some(batch)) => self.seen.add(batch),
                Ok(None) => return,
                Err(error) => self.seen.terminal = Some(error),
            }
        }
    }

    /// Drain and judge until the condition holds over what has been seen.
    fn wait_for(&mut self, description: &str, condition: impl FnMut(&Seen) -> Observed<()>) {
        self.wait_within(budget(), description, condition);
    }

    /// The same wait, for a case whose bound is its own rather than the
    /// target's.
    fn wait_within(
        &mut self,
        budget: Budget,
        description: &str,
        mut condition: impl FnMut(&Seen) -> Observed<()>,
    ) {
        wait_until(description, budget, || {
            self.drain();
            condition(&self.seen)
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
    }

    fn wait_for_roots(&mut self, expected: &BTreeSet<PathBuf>, description: &'static str) {
        self.wait_for(description, |seen| {
            let missing: Vec<_> = expected
                .iter()
                .filter(|path| !seen.covers(path))
                .cloned()
                .collect();
            if missing.is_empty() {
                Observed::Met(())
            } else {
                Observed::Pending(format!(
                    "changed paths covered by no reported invalidation: {missing:?}; {}",
                    seen.state()
                ))
            }
        });
    }
}

#[test]
fn burst_and_editor_atomic_save_cover_every_changed_path() {
    let scratch = Scratch::new("burst-save");
    let destination = scratch.vault().join("notes/document.md");
    std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
    std::fs::write(&destination, b"old\n").unwrap();
    let mut collector = Collector::start(&scratch.vault(), &scratch.schema());

    let expected = BTreeSet::from([
        PathBuf::from("nested/one.md"),
        PathBuf::from("nested/two.txt"),
        PathBuf::from("elsewhere/three.md"),
        PathBuf::from("notes/document.md"),
    ]);
    for relative in ["nested/one.md", "nested/two.txt", "elsewhere/three.md"] {
        let path = scratch.vault().join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"first\n").unwrap();
    }
    let temporary = scratch.vault().join("notes/.document.md.swp");
    std::fs::write(&temporary, b"new\n").unwrap();
    std::fs::rename(&temporary, &destination).unwrap();

    collector.wait_for_roots(
        &expected,
        "burst and atomic save to report every changed path",
    );
}

/// **A link inside the vault is an entry, not a way out of it.** The vault
/// walk never follows a link, so what a linked folder outside the vault holds
/// is no part of the vault, and a watcher that followed the link would install
/// coverage across whatever tree it points at.
///
/// The closing negative is bounded by a later change, not by a clock: a
/// backend delivers in order, so once the vault's own later write is reported,
/// a report of the earlier write behind the link would already have arrived.
///
/// The link's own creation is settled before attaching. FSEvents can deliver
/// it after [`Collector::start`] has emptied coverage, and a `linked` root is
/// at or above `linked/behind.md`, so a late report of the link would read as
/// a report of the write behind it. Settling runs a platform watcher, so the
/// real-watcher lease is taken first and held through the collection.
#[cfg(unix)]
#[test]
fn a_change_behind_a_linked_folder_outside_the_vault_is_not_reported() {
    let scratch = Scratch::new("linked-folder");
    let outside = scratch.tree.join("outside");
    std::fs::create_dir_all(&outside).expect("a folder outside the vault");
    std::os::unix::fs::symlink(&outside, scratch.vault().join("linked"))
        .expect("an in-vault link to it");
    let lease = Lease::hold_exclusive(isolation::REAL_WATCHER, lease_budget());
    norn_fs::watch::settle_prior_changes(scratch.tree.root(), budget().work())
        .expect("the link's creation has passed through the backend");
    let mut collector = Collector::start_holding(lease, watch, &scratch.vault(), &scratch.schema());

    std::fs::write(outside.join("behind.md"), b"behind\n").expect("a write behind the link");
    std::fs::write(scratch.vault().join("after.md"), b"after\n").expect("a later vault write");

    collector.wait_for("the later vault write to be reported", |seen| {
        if seen.reported(Path::new("after.md")) {
            Observed::Met(())
        } else {
            Observed::Pending(seen.state())
        }
    });
    assert!(
        !collector.seen.reported(Path::new("linked/behind.md")),
        "a write behind an in-vault link was reported: {}",
        collector.seen.state()
    );
}

#[test]
fn a_sync_catch_up_covers_every_path_across_settled_batches() {
    let scratch = Scratch::new("sync-catch-up");
    let mut collector = Collector::start(&scratch.vault(), &scratch.schema());
    let mut expected = BTreeSet::new();

    for index in 0..128 {
        let relative = PathBuf::from(format!("sync/{index:03}.md"));
        let path = scratch.vault().join(&relative);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
        std::fs::write(path, format!("revision {index}\n")).expect("a synced document");
        expected.insert(relative);
        thread::sleep(Duration::from_millis(5));
    }

    collector.wait_for_roots(&expected, "the sync catch-up to report every changed path");
}

/// The fixture's own schema write is settled before attaching. FSEvents can
/// deliver it after [`Collector::start`] has emptied coverage, and that late
/// delivery sets `schema_dirty` just as the replacement does, so the wait
/// below could be met by the fixture rather than by the change it asserts.
/// Settling runs a platform watcher, so the real-watcher lease is taken first
/// and held through the collection.
#[test]
fn external_schema_changes_and_vault_root_loss_are_reported() {
    let scratch = Scratch::new("coverage");
    let lease = Lease::hold_exclusive(isolation::REAL_WATCHER, lease_budget());
    norn_fs::watch::settle_prior_changes(scratch.tree.root(), budget().work())
        .expect("the fixture's schema write has passed through the backend");
    let schema = scratch.schema();
    let schema_parent = schema.parent().expect("a schema parent");
    let watched_schema = match PathNormalizer::detect(schema_parent)
        .expect("schema-parent case behavior")
        .case_sensitivity()
    {
        // The configured spelling and callback spelling may differ while
        // identifying the same file. The macOS platform gate binds that path.
        CaseSensitivity::Insensitive => schema_parent.join("SCHEMA.TOML"),
        CaseSensitivity::Sensitive => schema.clone(),
    };
    let mut collector = Collector::start_holding(lease, watch, &scratch.vault(), &watched_schema);

    let replacement = scratch.tree.join("schema/.schema.toml.new");
    std::fs::write(&replacement, b"version = 2\n").expect("a replacement schema");
    std::fs::rename(&replacement, scratch.schema()).expect("the schema replacement");
    collector.wait_for("the external schema replacement to be reported", |seen| {
        if seen.schema_dirty {
            Observed::Met(())
        } else {
            Observed::Pending(seen.state())
        }
    });

    let canonical_vault = std::fs::canonicalize(scratch.vault()).expect("the canonical vault root");
    std::fs::remove_dir_all(scratch.vault()).expect("removing the watched root");
    collector.wait_for(
        "vault root loss to terminate the subscription",
        |seen| match &seen.terminal {
            Some(WatchError::CoverageLost(path)) if path == &canonical_vault => Observed::Met(()),
            terminal => Observed::Pending(format!("terminal state is {terminal:?}")),
        },
    );
}

/// **An in-vault schema whose folder does not stand yet is covered**: a vault
/// that declares no schema is watched over its default schema's path, and the
/// schema written there later is reported as a change to that schema.
#[test]
fn an_in_vault_schema_whose_folder_does_not_stand_yet_is_covered_once_written() {
    let scratch = Scratch::new("absent-schema-folder");
    let schema = scratch.vault().join(".norn/schema.yaml");
    let mut collector = Collector::start(&scratch.vault(), &schema);

    std::fs::create_dir_all(schema.parent().expect("a parent")).expect("the schema folder");
    std::fs::write(&schema, b"version: 1\n").expect("the schema");
    collector.wait_for("the written schema to be reported", |seen| {
        if seen.schema_dirty || seen.covers(Path::new(".norn/schema.yaml")) {
            Observed::Met(())
        } else {
            Observed::Pending(seen.state())
        }
    });
}

#[cfg(unix)]
#[test]
fn retargeting_a_registered_symlink_root_or_ancestor_ends_native_and_polled_coverage() {
    retargeting_a_registered_symbolic_link_root_ends_coverage(watch);
    retargeting_a_registered_symbolic_link_root_ends_coverage(watch_polling);
    retargeting_a_symbolic_link_ancestor_ends_coverage(watch);
    retargeting_a_symbolic_link_ancestor_ends_coverage(watch_polling);
}

#[cfg(unix)]
fn retargeting_a_registered_symbolic_link_root_ends_coverage(establish: Establish) {
    use std::os::unix::fs::symlink;

    let scratch = Scratch::new("symbolic-link-root-retarget");
    let registered = scratch.tree.join("current");
    let replacement = scratch.tree.join("current.next");
    let next = scratch.tree.join("next");
    std::fs::create_dir(&next).expect("the next vault root");
    symlink(scratch.vault(), &registered).expect("the registered root link");
    let covered = std::fs::canonicalize(&registered).expect("the covered vault root");
    let mut collector = Collector::start_over(establish, &registered, &scratch.schema());

    symlink(&next, &replacement).expect("the replacement root link");
    std::fs::rename(&replacement, &registered).expect("retargeting the registered root");

    collector.wait_for(
        "the registered root retarget to end coverage",
        |seen| match &seen.terminal {
            Some(WatchError::CoverageLost(path)) if path == &covered => Observed::Met(()),
            terminal => Observed::Pending(format!("terminal state is {terminal:?}")),
        },
    );
}

#[cfg(unix)]
fn retargeting_a_symbolic_link_ancestor_ends_coverage(establish: Establish) {
    use std::os::unix::fs::symlink;

    let scratch = Scratch::new("symbolic-link-ancestor-retarget");
    let first = scratch.tree.join("first");
    let next = scratch.tree.join("next");
    let active = scratch.tree.join("active");
    let replacement = scratch.tree.join("active.next");
    std::fs::create_dir_all(first.join("vault")).expect("the first vault root");
    std::fs::create_dir_all(next.join("vault")).expect("the next vault root");
    symlink(&first, &active).expect("the registered ancestor link");
    let registered = active.join("vault");
    let covered = std::fs::canonicalize(&registered).expect("the covered vault root");
    let mut collector = Collector::start_over(establish, &registered, &scratch.schema());

    symlink(&next, &replacement).expect("the replacement ancestor link");
    std::fs::rename(&replacement, &active).expect("retargeting the registered ancestor");

    collector.wait_for(
        "the registered ancestor retarget to end coverage",
        |seen| match &seen.terminal {
            Some(WatchError::CoverageLost(path)) if path == &covered => Observed::Met(()),
            terminal => Observed::Pending(format!("terminal state is {terminal:?}")),
        },
    );
}

/// **The boundary is a marker, and the write behind it comes back.** A single
/// write made the moment coverage is installed is reported for its own path,
/// after a boundary the backend itself delivered.
///
/// This is the case a canary cannot stand in for. The canary is rewritten
/// until one of its writes is reported, so it proves the stream is live and
/// says nothing about any earlier write. Here the write happens once and the
/// report is required afterwards, so what the case fails over is a fact the
/// backend delivered exactly once or not at all.
///
/// **What the write does not race is the start of the stream.** Installing
/// coverage blocks until the platform hands its runloop back, so the write
/// that follows lands after the stream has started, and no case here can
/// place a write inside a window it cannot observe the edges of. What the
/// case does hold the backend to is everything after that: the marker that
/// closes the event-history replay is delivered — without it nothing ever
/// publishes `Live` and [`Subscription::synchronize`] returns expiry instead —
/// and the write itself comes back as its own path rather than as a rescan.
#[test]
fn a_write_issued_before_synchronization_is_reported_for_its_own_path() {
    let scratch = Scratch::new("synchronization-race");
    let vault = scratch.vault();
    let lease = Lease::hold_exclusive(isolation::REAL_WATCHER, lease_budget());
    let (subscription, _own_writes) =
        watch(&vault, &scratch.schema(), &[]).expect("watch coverage is active");

    let racing = subscription.state();
    std::fs::write(vault.join("raced.md"), b"raced\n").expect("the racing write");

    subscription
        .synchronize(SYNCHRONIZATION_DEADLINE)
        .expect("coverage to become live");
    let mut collector = Collector::adopt(subscription, lease);
    // Every other case here retries its write until one is reported, so its
    // wait bounds a retry loop. This one writes once and cannot ask again, so
    // its wait bounds the platform's own delivery instead: a run that reaches
    // this is a stream that went silent, not a machine that was slow.
    collector.wait_within(
        Budget::new(Duration::from_secs(60), Duration::from_millis(250)),
        "the racing write to be reported",
        |seen| {
            if seen.reported(Path::new("raced.md")) {
                Observed::Met(())
            } else {
                Observed::Pending(format!(
                    "a write made while the subscription was {racing:?} went unreported; {}",
                    seen.state()
                ))
            }
        },
    );
}

/// The daemon has numbered both writes before registration. A stream started
/// at the right ID still loses them if either path filters at registration time.
#[cfg(target_os = "macos")]
#[test]
fn history_reaches_every_edge_before_the_marker_and_delivery_end() {
    use notify::{PathOp, Watcher, fsevent};
    use std::sync::mpsc;

    enum Report {
        Event(notify::Result<notify::Event>),
        History,
        End,
    }

    let scratch = Scratch::new("history");
    let _lease = Lease::hold_exclusive(isolation::REAL_WATCHER, lease_budget());
    let deep = scratch.vault().join("folder/note.md");
    let direct = scratch.schema().with_file_name("extra.toml");
    std::fs::create_dir(deep.parent().unwrap()).unwrap();
    let since = fsevent::current_event_id();
    std::fs::write(&deep, "saved").unwrap();
    std::fs::write(&direct, "version = 1").unwrap();
    norn_fs::watch::settle_prior_changes(scratch.tree.root(), budget().work()).unwrap();

    let (events, reports) = mpsc::channel();
    let history = events.clone();
    let end = events.clone();
    let mut watcher = fsevent::FsEventWatcher::with_event_history(
        move |event| {
            let _ = events.send(Report::Event(event));
        },
        since,
        move || {
            let _ = history.send(Report::History);
        },
        move || {
            let _ = end.send(Report::End);
        },
    )
    .unwrap();
    watcher
        .update_paths(vec![
            PathOp::watch_recursive(scratch.vault()),
            PathOp::watch_non_recursive(direct.parent().unwrap()),
        ])
        .unwrap();

    let deadline = std::time::Instant::now() + budget().work();
    let mut seen = BTreeSet::new();
    let mut done = false;
    loop {
        match reports
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .unwrap()
        {
            Report::Event(event) => seen.extend(event.unwrap().paths),
            Report::History => {
                assert!(seen.contains(&deep) && seen.contains(&direct), "{seen:?}");
                assert!(!done);
                done = true;
            }
            Report::End if done => break,
            Report::End => {}
        }
    }
}

/// **A dot-led path is no part of the vault, and a control file beneath one
/// still reports.** The subscription is given `.norn/config.toml` as a
/// control file: a write to it is reported for its own path though `.norn` is
/// dot-led, while a write under `.trash` is dropped before it reaches a batch.
/// An ordinary write after both bounds the wait.
#[test]
fn a_dot_led_write_is_dropped_and_a_control_file_beneath_one_reports() {
    let scratch = Scratch::new("dot-led-control");
    let vault = scratch.vault();
    std::fs::create_dir_all(vault.join(".norn")).expect("the control folder");
    std::fs::create_dir_all(vault.join(".trash")).expect("a dot-led folder");
    let lease = Lease::hold_exclusive(isolation::REAL_WATCHER, lease_budget());
    let (subscription, _own_writes) =
        watch(&vault, &scratch.schema(), &[Path::new(".norn/config.toml")])
            .expect("watch coverage is active");
    subscription
        .synchronize(SYNCHRONIZATION_DEADLINE)
        .expect("coverage to become live");
    let mut collector = Collector::adopt(subscription, lease);

    std::fs::write(vault.join(".trash/note.md"), b"trashed\n").expect("the dot-led write");
    std::fs::write(vault.join(".norn/config.toml"), b"").expect("the control write");
    std::fs::write(vault.join("after.md"), b"after\n").expect("the ordinary write");
    collector.wait_within(
        Budget::new(Duration::from_secs(60), Duration::from_millis(250)),
        "the control and ordinary writes to be reported",
        |seen| {
            if seen.reported(Path::new(".norn/config.toml")) && seen.reported(Path::new("after.md"))
            {
                Observed::Met(())
            } else {
                Observed::Pending(seen.state())
            }
        },
    );
    collector.drain();
    assert!(
        !collector.seen.reported(Path::new(".trash/note.md"))
            && !collector.seen.reported(Path::new(".trash")),
        "a dot-led write reached a batch: {}",
        collector.seen.state()
    );
}

/// **One boundary covers every volume the plan touches.** A schema edge on a
/// second volume synchronizes with the vault's own edge and reports.
///
/// The identifiers a native macOS stream replays from come from one per-host
/// source that advances across every attached volume, which is what makes a
/// single boundary a claim about the whole plan rather than about one
/// filesystem. A plan whose edges sit on different volumes is where that
/// claim is worth something, so it is the topology this case builds.
///
/// The schema's first write is settled before attaching. The case collects
/// from the moment `watch` returns, and FSEvents can deliver that write on the
/// live side of the boundary, so it would satisfy the schema half of the wait
/// without the replacement. The settle sentinel lands in the schema's own
/// folder, where no delivery for it can mark the schema dirty.
#[test]
fn a_plan_spanning_two_volumes_synchronizes_and_reports_from_both() {
    let scratch = Scratch::new("multi-volume");
    let volume = match Volume::provision("schema") {
        Ok(volume) => volume,
        Err(reason) => {
            eprintln!(
                "no second volume available, so the multi-volume plan is unasserted: {reason}"
            );
            return;
        }
    };
    let schema = volume.mount().join("schema.toml");
    std::fs::write(&schema, b"version = 1\n").expect("a schema on the second volume");

    let lease = Lease::hold_exclusive(isolation::REAL_WATCHER, lease_budget());
    norn_fs::watch::settle_prior_changes(volume.mount(), budget().work())
        .expect("the schema's first write has passed through the backend");
    let (subscription, _own_writes) =
        watch(&scratch.vault(), &schema, &[]).expect("watch coverage is active across two volumes");

    // Both changes are made before the boundary is waited on, so what has to
    // cover the second volume's change is the replay the boundary closes. A
    // boundary that only spanned the vault's own volume would report the
    // document and leave the schema to whatever the stream happened to catch.
    std::fs::write(scratch.vault().join("note.md"), b"note\n").expect("a document write");
    let replacement = volume.mount().join(".schema.toml.new");
    std::fs::write(&replacement, b"version = 2\n").expect("a replacement schema");
    std::fs::rename(&replacement, &schema).expect("the schema replacement");

    subscription
        .synchronize(SYNCHRONIZATION_DEADLINE)
        .expect("one boundary to cover a plan spanning two volumes");
    let mut collector = Collector::adopt(subscription, lease);

    collector.wait_for("both volumes to report their own change", |seen| {
        match (seen.reported(Path::new("note.md")), seen.schema_dirty) {
            (true, true) => Observed::Met(()),
            _ => Observed::Pending(seen.state()),
        }
    });
}

#[test]
fn subscription_case_behaviour_lease_window_and_rescan_predicate() {
    let mut seen = Seen::default();
    seen.rescans.insert(RescanScope::Vault);
    assert!(seen.covers(Path::new(CANARY)));
    assert!(!seen.reported(Path::new(CANARY)));

    let scratch = Scratch::new("lease-and-case");
    let collector = Collector::start(&scratch.vault(), &scratch.schema());
    let proven = PathNormalizer::detect(collector.subscription.covered_root())
        .unwrap()
        .case_sensitivity();
    assert_eq!(collector.subscription.case_sensitivity(), proven);

    // Contested from another thread, as a sibling case would contest it: a
    // second hold on this thread is refused as reentrant before it looks.
    let contested = std::thread::spawn(|| {
        Lease::try_hold(
            isolation::REAL_WATCHER,
            Budget::new(Duration::from_millis(50), Duration::from_millis(250)),
        )
        .map(drop)
    })
    .join()
    .expect("the contesting thread");
    assert!(contested.is_err());

    drop(collector);
    drop(Lease::hold_exclusive(
        isolation::REAL_WATCHER,
        lease_budget(),
    ));
}

#[cfg(target_os = "linux")]
#[test]
fn a_denied_subdirectory_withholds_native_coverage_there_only() {
    use notify::Watcher;
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("denied-subdirectory");
    let vault = scratch.vault();
    let denied = vault.join("a-denied");
    std::fs::create_dir(&denied).unwrap();
    std::fs::create_dir(vault.join("z-open")).unwrap();
    std::fs::write(vault.join("z-open/note.md"), b"before").unwrap();
    std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read_dir(&denied).is_ok() {
        eprintln!("this account bypasses directory modes; native denial is unasserted");
        return;
    }

    let mut collector = Collector::start(&vault, &scratch.schema());
    std::fs::write(vault.join("z-open/note.md"), b"after").unwrap();
    collector.wait_for("the readable sibling to remain covered", |seen| {
        assert!(seen.terminal.is_none(), "{}", seen.state());
        if seen.reported(Path::new("z-open/note.md")) {
            Observed::Met(())
        } else {
            Observed::Pending(seen.state())
        }
    });

    let mut root_watcher = notify::INotifyWatcher::with_watch_table(|_| {}).unwrap();
    let refusal = root_watcher
        .watch(&denied, notify::RecursiveMode::Recursive)
        .expect_err("denial at the watched root still refuses installation");
    assert!(
        matches!(&refusal.kind, notify::ErrorKind::Io(error)
            if error.kind() == std::io::ErrorKind::PermissionDenied),
        "{refusal:?}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn restoring_a_denied_directory_reports_it_and_covers_it_again() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("restored-subdirectory");
    let vault = scratch.vault();
    let denied = vault.join("D");
    std::fs::create_dir_all(denied.join("nested")).unwrap();
    let note = denied.join("nested/note.md");
    std::fs::write(&note, b"before").unwrap();
    std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read_dir(&denied).is_ok() {
        eprintln!("this account bypasses directory modes; native restoration is unasserted");
        return;
    }

    let mut collector = Collector::start(&vault, &scratch.schema());
    std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o755)).unwrap();
    collector.wait_for("the parent's attribute report to requeue D", |seen| {
        assert!(seen.terminal.is_none(), "{}", seen.state());
        if seen.roots.contains(Path::new("D")) {
            Observed::Met(())
        } else {
            Observed::Pending(seen.state())
        }
    });

    collector.seen = Seen::default();
    std::fs::write(&note, b"after").unwrap();
    collector.wait_for("a later write beneath D to have native coverage", |seen| {
        assert!(seen.terminal.is_none(), "{}", seen.state());
        if seen.roots.contains(Path::new("D/nested/note.md")) {
            Observed::Met(())
        } else {
            Observed::Pending(seen.state())
        }
    });
}

/// **A settle barrier returns only after every report made before it was
/// ingested.** Each of a hundred rounds writes a document and then passes the
/// barrier; the
/// build authority must already hold a report at that document when it
/// returns, which a barrier that did not wait for its sentinel's delivery
/// would rarely see. The sentinels themselves record nothing and are gone
/// afterwards, and two barriers in flight at once both pass.
#[cfg(feature = "induced-failure")]
#[test]
fn a_settle_barrier_returns_after_the_reports_of_writes_made_before_it() {
    let scratch = Scratch::new("settle-barrier");
    let vault = scratch.vault();
    let _lease = Lease::hold_exclusive(isolation::REAL_WATCHER, lease_budget());
    let (subscription, _own_writes) =
        watch(&vault, &scratch.schema(), &[]).expect("watch coverage is active");
    subscription
        .synchronize(SYNCHRONIZATION_DEADLINE)
        .expect("coverage to become live");
    let authority = subscription
        .capture_build_authority(&[])
        .expect("unchanged coverage");
    let normalizer = PathNormalizer::detect(&vault).expect("the vault's case behavior");
    for round in 0..100 {
        let name = format!("doc{round:03}.md");
        let root = normalizer
            .normalize(Path::new(&name))
            .expect("a vault path");
        let before = authority.sequence();
        std::fs::write(vault.join(&name), b"# Changed\n").expect("the write");
        authority
            .settle_changes(budget().work())
            .expect("the barrier's sentinel is delivered");
        let reported = authority.visit_roots(|_, roots| {
            Iterator::find(&mut &mut *roots, |(path, ..)| **path == root).map(|(_, at, ..)| at)
        });
        assert!(
            reported.is_some_and(|at| at > before),
            "round {round}: the barrier returned before the write's report"
        );
    }
    std::thread::scope(|scope| {
        let first = scope.spawn(|| authority.settle_changes(budget().work()));
        let second = scope.spawn(|| authority.settle_changes(budget().work()));
        first.join().unwrap().expect("the first concurrent barrier");
        second
            .join()
            .unwrap()
            .expect("the second concurrent barrier");
    });
    let roots: Vec<String> = authority.visit_roots(|_, roots| {
        let mut names = Vec::new();
        for (path, ..) in roots {
            names.push(path.as_path().to_string_lossy().into_owned());
        }
        names
    });
    assert!(
        roots.iter().all(|path| path.starts_with("doc")),
        "a sentinel recorded a root: {roots:?}"
    );
    let leftover: Vec<_> = std::fs::read_dir(&vault)
        .expect("the vault lists")
        .flatten()
        .map(|entry| entry.file_name())
        .filter(|name| name.to_string_lossy().starts_with(".norn-received-"))
        .collect();
    assert!(leftover.is_empty(), "sentinels left behind: {leftover:?}");
}

/// What the inotify backend delivers over one vault, and what a case does the
/// moment something is reported.
///
/// The act runs inside a delivery, on the backend's own thread. So it stands
/// after that report and before the next thing the backend does, by order and
/// not by timing.
#[cfg(target_os = "linux")]
struct NativeReports {
    _watcher: notify::INotifyWatcher,
    reports: std::sync::mpsc::Receiver<notify::Result<notify::Event>>,
    vault: PathBuf,
}

#[cfg(target_os = "linux")]
impl NativeReports {
    /// Act once, inside the first report that names `named` alone.
    fn over(vault: &Path, named: &str, act: impl FnOnce(&Path) + Send + 'static) -> Self {
        let named = std::fs::canonicalize(vault).unwrap().join(named);
        let mut act = Some(act);
        Self::acting(vault, move |event| {
            if event.paths == [named.clone()]
                && let Some(act) = act.take()
            {
                act(&named);
                return true;
            }
            false
        })
    }

    /// Put `act` to every report; it answers whether it did something there.
    fn acting(vault: &Path, mut act: impl FnMut(&notify::Event) -> bool + Send + 'static) -> Self {
        use notify::Watcher;

        let vault = std::fs::canonicalize(vault).unwrap();
        let (report, reports) = std::sync::mpsc::channel();
        let mut watcher = notify::INotifyWatcher::with_watch_table(
            move |result: notify::Result<notify::Event>| {
                // A case that ended early has dropped its receiver.
                let _ = report.send(result.as_ref().map(Clone::clone).map_err(|error| {
                    notify::Error::new(match &error.kind {
                        notify::ErrorKind::MaxFilesWatch => notify::ErrorKind::MaxFilesWatch,
                        other => notify::ErrorKind::Generic(format!("{other:?}")),
                    })
                }));
                if result.is_ok_and(|event| act(&event)) {
                    let _ = report.send(Ok(notify::Event::new(notify::EventKind::Other)));
                }
            },
        )
        .unwrap();
        watcher
            .watch(&vault, notify::RecursiveMode::Recursive)
            .unwrap();
        NativeReports {
            _watcher: watcher,
            reports,
            vault,
        }
    }

    fn next(&self) -> notify::Result<notify::Event> {
        self.reports
            .recv_timeout(budget().work())
            .expect("the backend to go on delivering")
    }

    /// Wait until the case has acted: every report after this was delivered
    /// after the act.
    fn acted(&self) {
        // An overflow names no path either, and is told before the act.
        while !self
            .next()
            .is_ok_and(|event| event.paths.is_empty() && !event.need_rescan())
        {}
    }

    /// Every path reported to have changed up to the report of a file made
    /// now, vault-relative, and every error. Reports come in the order the
    /// changes were made, so what is not here was not reported.
    fn up_to_now(&self) -> (Vec<PathBuf>, Vec<notify::Error>) {
        let marker = norn_testkit::scratch::unique_name("marker");
        std::fs::write(self.vault.join(&marker), b"").unwrap();
        let (mut paths, mut errors) = (Vec::new(), Vec::new());
        loop {
            match self.next() {
                Err(error) => errors.push(error),
                Ok(event) if matches!(event.kind, notify::EventKind::Access(_)) => {}
                Ok(event) => {
                    for path in event.paths {
                        let path = path.strip_prefix(&self.vault).unwrap().to_owned();
                        if path == Path::new(&marker) {
                            return (paths, errors);
                        }
                        paths.push(path);
                    }
                }
            }
        }
    }

    /// Wait until a write to `note` is reported at its own path: its folder is
    /// watched, whenever that came to be.
    fn comes_to_cover(&self, note: &str) {
        wait_for_a_write(&format!("a write to {note}"), || {
            std::fs::write(self.vault.join(note), b"later").unwrap();
            let (paths, errors) = self.up_to_now();
            assert!(errors.is_empty(), "{note}: {errors:?}");
            if paths.contains(&PathBuf::from(note)) {
                Observed::Met(())
            } else {
                Observed::Pending(format!("{paths:?}"))
            }
        });
    }
}

/// **A note saved in a new folder is reported however soon after its folder.**
/// A reader that acts on the folder's report may have read the folder before the
/// note is saved, so the note needs a report of its own, or one of a folder
/// above it, that comes after the save. The case saves inside the folder's
/// report, which is as soon as any writer that waits for one could.
#[cfg(target_os = "linux")]
#[test]
fn a_note_saved_as_its_new_folder_is_reported_has_a_later_report() {
    let made_alone = |vault: &Path, _: &Path| std::fs::create_dir(vault.join("new")).unwrap();
    let made_as_a_tree =
        |vault: &Path, _: &Path| std::fs::create_dir_all(vault.join("new/a/b")).unwrap();
    let moved_in = |vault: &Path, outside: &Path| {
        std::fs::rename(outside.join("tree"), vault.join("new")).unwrap();
    };
    let moved_within =
        |vault: &Path, _: &Path| std::fs::rename(vault.join("old"), vault.join("new")).unwrap();
    type Arrival = fn(&Path, &Path);
    let arrivals: [(&str, Arrival); 4] = [
        ("made-alone", made_alone),
        ("made-as-a-tree", made_as_a_tree),
        ("moved-in", moved_in),
        ("moved-within", moved_within),
    ];
    for (label, arrive) in arrivals {
        let scratch = Scratch::new(label);
        let outside = scratch.vault().with_file_name("outside");
        std::fs::create_dir_all(outside.join("tree/a/b")).unwrap();
        std::fs::create_dir_all(scratch.vault().join("old/a/b")).unwrap();
        let notes = ["new/note.md", "new/a/b/note.md"];
        let native = NativeReports::over(&scratch.vault(), "new", |folder| {
            std::fs::create_dir_all(folder.join("a/b")).unwrap();
            std::fs::write(folder.join("note.md"), b"note").unwrap();
            std::fs::write(folder.join("a/b/note.md"), b"note").unwrap();
        });
        arrive(&native.vault, &outside);
        native.acted();
        let (paths, errors) = native.up_to_now();
        assert!(errors.is_empty(), "{label}: {errors:?}");
        for note in notes {
            assert!(
                paths.iter().any(|path| Path::new(note).starts_with(path)),
                "{label}: no report covers {note}: {paths:?}"
            );
            native.comes_to_cover(note);
        }
    }
}

/// **Folders moved, removed and made again in one burst end up watched as they
/// stand.** The backend meets the whole burst after it is over, so what it reads
/// of a path is what stands there last, and an older report of that path must
/// not take the watch away.
#[cfg(target_os = "linux")]
#[test]
fn folders_moved_and_remade_in_one_burst_are_covered_as_they_stand() {
    let scratch = Scratch::new("folder-burst");
    for folder in ["old/sub", "swapped", "remade/sub"] {
        std::fs::create_dir_all(scratch.vault().join(folder)).unwrap();
    }
    let native = NativeReports::over(&scratch.vault(), "gate", |gate| {
        let at = |path: &str| gate.with_file_name(path);
        std::fs::rename(at("old"), at("moved")).unwrap();
        std::fs::rename(at("moved"), at("settled")).unwrap();
        std::fs::rename(at("swapped"), at("aside")).unwrap();
        std::fs::create_dir(at("swapped")).unwrap();
        for _ in 0..2 {
            std::fs::remove_dir_all(at("remade")).unwrap();
            std::fs::create_dir_all(at("remade/sub")).unwrap();
        }
    });
    std::fs::write(native.vault.join("gate"), b"").unwrap();
    native.acted();
    for folder in ["settled/sub", "aside", "swapped", "remade/sub"] {
        native.comes_to_cover(&format!("{folder}/note.md"));
    }
}

/// **A moved folder stays covered when its old name is used again.** Watches
/// follow the folder and not its name, so a file made and removed at an old
/// name says nothing of the folder that left it. A subfolder removed before the
/// move is what once left the old names behind.
#[cfg(target_os = "linux")]
#[test]
fn a_moved_folder_stays_covered_when_its_old_name_is_used_again() {
    let scratch = Scratch::new("reused-name");
    let vault = scratch.vault();
    let kept: Vec<String> = (0..8).map(|index| format!("kept{index}")).collect();
    for name in &kept {
        std::fs::create_dir_all(vault.join("old").join(name)).unwrap();
        std::fs::create_dir_all(vault.join("old").join(format!("not-{name}"))).unwrap();
    }
    let native = NativeReports::over(&vault, "unnamed", |_| {});
    for name in &kept {
        std::fs::remove_dir(vault.join("old").join(format!("not-{name}"))).unwrap();
    }
    native.up_to_now();
    std::fs::rename(vault.join("old"), vault.join("new")).unwrap();
    std::fs::create_dir(vault.join("old")).unwrap();
    native.comes_to_cover("old/note.md");
    for name in &kept {
        std::fs::write(vault.join("old").join(name), b"a file").unwrap();
        std::fs::remove_file(vault.join("old").join(name)).unwrap();
    }
    native.up_to_now();
    for name in &kept {
        let note = PathBuf::from("new").join(name).join("note.md");
        std::fs::write(vault.join(&note), b"note").unwrap();
        let (paths, errors) = native.up_to_now();
        assert!(errors.is_empty(), "{errors:?}");
        assert!(paths.contains(&note), "{} unreported", note.display());
    }
}

/// **A folder no watch can be installed on ends nothing.** One that is gone
/// again, or denied, when the backend comes to it is reported once, no error
/// follows, and the folders after it are covered. A denied one is covered once
/// access returns.
#[cfg(target_os = "linux")]
#[test]
fn a_new_folder_that_cannot_be_watched_is_reported_and_ends_nothing() {
    use std::os::unix::fs::PermissionsExt;

    let mode = |mode| std::fs::Permissions::from_mode(mode);
    for (label, denied) in [("removed-folder", false), ("denied-folder", true)] {
        let scratch = Scratch::new(label);
        let native = NativeReports::over(&scratch.vault(), "gate", move |gate| {
            let folder = gate.with_file_name("unwatched");
            std::fs::create_dir(&folder).unwrap();
            if denied {
                std::fs::set_permissions(&folder, mode(0o000)).unwrap();
            } else {
                std::fs::remove_dir(&folder).unwrap();
            }
            std::fs::create_dir(gate.with_file_name("next")).unwrap();
        });
        std::fs::write(native.vault.join("gate"), b"").unwrap();
        native.acted();
        let folder = native.vault.join("unwatched");
        if denied && std::fs::read_dir(&folder).is_ok() {
            eprintln!("this account bypasses directory modes; a denied folder is unasserted");
            continue;
        }
        let (paths, errors) = native.up_to_now();
        assert!(errors.is_empty(), "{label}: {errors:?}");
        // Its appearing, and the change that kept the watch off.
        let reports = paths.iter().filter(|path| *path == Path::new("unwatched"));
        assert_eq!(reports.count(), 2, "{label}: {paths:?}");
        assert!(paths.contains(&PathBuf::from("next")), "{label}: {paths:?}");
        native.comes_to_cover("next/note.md");
        if denied {
            std::fs::set_permissions(&folder, mode(0o755)).unwrap();
            native.comes_to_cover("unwatched/note.md");
        }
    }
}

/// Run the case `name` again in a process whose user may hold `limit` watches,
/// and answer false; or answer true in that process.
#[cfg(target_os = "linux")]
pub(crate) fn under_a_watch_limit(name: &str, limit: usize) -> bool {
    in_namespaces_of_its_own(
        name,
        &format!("echo {limit} > /proc/sys/user/max_inotify_watches"),
    )
}

/// Run the case `name` again in a process that is root in user and mount
/// namespaces of its own, once `setup` has run there, and answer false; or answer
/// true in that process. No other case meets the limits and mounts made there.
#[cfg(target_os = "linux")]
pub(crate) fn in_namespaces_of_its_own(name: &str, setup: &str) -> bool {
    const INSIDE: &str = "NORN_FS_TEST_IN_NAMESPACES_OF_ITS_OWN";
    if std::env::var_os(INSIDE).is_some() {
        return true;
    }
    let run = std::process::Command::new("unshare")
        .args(["--user", "--map-root-user", "--mount", "sh", "-c"])
        .arg(format!("{setup} && echo inside && exec \"$0\" \"$@\""))
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "--nocapture"])
        .arg(name)
        .env(INSIDE, "1")
        .output();
    match run {
        Ok(run) if run.stdout.starts_with(b"inside") => assert!(
            run.status.success() && String::from_utf8_lossy(&run.stdout).contains("1 passed"),
            "{}{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        ),
        refused => eprintln!("no namespaces of its own; {name} is unasserted: {refused:?}"),
    }
    false
}

/// **A new folder past the watch limit is reported, and then ends coverage.**
#[cfg(target_os = "linux")]
#[test]
fn a_new_folder_past_the_watch_limit_is_reported_and_then_an_error() {
    // The root and one folder are all the limit allows.
    if !under_a_watch_limit(
        "watcher::a_new_folder_past_the_watch_limit_is_reported_and_then_an_error",
        2,
    ) {
        return;
    }
    let scratch = Scratch::new("watch-limit");
    let native = NativeReports::over(&scratch.vault(), "second", |_| {});
    std::fs::create_dir(native.vault.join("first")).unwrap();
    native.comes_to_cover("first/note.md");
    std::fs::create_dir(native.vault.join("second")).unwrap();
    native.acted();
    let (_, errors) = native.up_to_now();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        matches!(errors[0].kind, notify::ErrorKind::MaxFilesWatch),
        "{errors:?}"
    );
}

/// **A folder made where another one stood keeps its own watch.** The folder
/// before it was moved and then emptied, and those reports come late. They name
/// what was beneath the folder that left, and say nothing of the new one.
#[cfg(target_os = "linux")]
#[test]
fn a_folder_made_where_another_stood_keeps_its_watch() {
    let scratch = Scratch::new("replaced-folder");
    std::fs::create_dir_all(scratch.vault().join("here/sub/deep")).unwrap();
    let native = NativeReports::over(&scratch.vault(), "gate", |gate| {
        let at = |path: &str| gate.with_file_name(path);
        // The backend looks at `there` for this folder and finds the moved one.
        std::fs::create_dir(at("there")).unwrap();
        std::fs::remove_dir(at("there")).unwrap();
        std::fs::rename(at("here"), at("there")).unwrap();
        std::fs::create_dir_all(at("here/sub/deep")).unwrap();
        std::fs::remove_dir_all(at("there/sub")).unwrap();
    });
    std::fs::write(native.vault.join("gate"), b"").unwrap();
    native.acted();
    for folder in ["here/sub/deep", "here/sub", "here", "there"] {
        native.comes_to_cover(&format!("{folder}/note.md"));
    }
}

/// Make more changes than the kernel queues for one watcher.
///
/// Called inside a delivery, so nothing is read meanwhile and the queue is
/// certain to overflow: what the caller changes next is lost.
#[cfg(target_os = "linux")]
pub(crate) fn overflow_the_queue(vault: &Path) {
    let holds: usize = std::fs::read_to_string("/proc/sys/fs/inotify/max_queued_events")
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let names = [vault.join("churn-a"), vault.join("churn-b")];
    std::fs::write(&names[0], b"").unwrap();
    // A rename is two reports.
    for turn in 0..=holds / 2 {
        std::fs::rename(&names[turn % 2], &names[(turn + 1) % 2]).unwrap();
    }
}

/// **Every folder is watched again before an overflow is reported.** Folders
/// made or moved while the queue was full were never reported, so nothing else
/// would ever watch them. A reader answers the overflow by reading the vault, so
/// a note saved as it is told has to be reported by itself.
#[cfg(target_os = "linux")]
#[test]
fn every_folder_is_watched_again_before_an_overflow_is_reported() {
    let scratch = Scratch::new("overflow");
    for folder in ["kept/sub", "old/sub", "removed/sub"] {
        std::fs::create_dir_all(scratch.vault().join(folder)).unwrap();
    }
    let notes = [
        "kept/sub/note.md",
        "moved/sub/note.md",
        "new/a/b/note.md",
        "removed/sub/note.md",
    ];
    let vault = std::fs::canonicalize(scratch.vault()).unwrap();
    let (mut flooded, mut told) = (false, false);
    let native = NativeReports::acting(&scratch.vault(), move |event| {
        if !flooded && event.paths == [vault.join("gate")] {
            overflow_the_queue(&vault);
            std::fs::create_dir_all(vault.join("new/a/b")).unwrap();
            std::fs::rename(vault.join("old"), vault.join("moved")).unwrap();
            std::fs::remove_dir_all(vault.join("removed")).unwrap();
            std::fs::create_dir_all(vault.join("removed/sub")).unwrap();
            flooded = true;
        } else if !told && event.need_rescan() {
            for note in notes {
                std::fs::write(vault.join(note), b"note").unwrap();
            }
            told = true;
            return true;
        }
        false
    });
    std::fs::write(native.vault.join("gate"), b"").unwrap();
    native.acted();
    let (paths, errors) = native.up_to_now();
    assert!(errors.is_empty(), "{errors:?}");
    for note in notes {
        assert!(paths.contains(&PathBuf::from(note)), "{note}: {paths:?}");
    }
}

/// **Watching the tree again is work the watcher does not report to itself.** A
/// vault with more than half as many folders as the queue holds changes would
/// otherwise overflow again with every walk, and never come to rest.
#[cfg(target_os = "linux")]
#[test]
fn an_overflow_in_a_vault_of_many_folders_is_reported_once() {
    let holds: usize = std::fs::read_to_string("/proc/sys/fs/inotify/max_queued_events")
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let scratch = Scratch::new("overflow-many");
    for index in 0..=holds / 2 {
        std::fs::create_dir(scratch.vault().join(format!("folder{index}"))).unwrap();
    }
    let vault = std::fs::canonicalize(scratch.vault()).unwrap();
    let overflows = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = std::sync::Arc::clone(&overflows);
    let mut flooded = false;
    let native = NativeReports::acting(&scratch.vault(), move |event| {
        if !flooded && event.paths == [vault.join("gate")] {
            overflow_the_queue(&vault);
            flooded = true;
        }
        if event.need_rescan() {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        event.need_rescan()
    });
    std::fs::write(native.vault.join("gate"), b"").unwrap();
    native.acted();
    for _ in 0..2 {
        let (_, errors) = native.up_to_now();
        assert!(errors.is_empty(), "{errors:?}");
    }
    assert_eq!(overflows.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// **Folders that come and go under the walk are no error.** Each overflow makes
/// the backend walk the vault while another writer makes and removes trees in it.
#[cfg(target_os = "linux")]
#[test]
fn folders_that_vanish_while_the_tree_is_watched_again_are_no_error() {
    let scratch = Scratch::new("overflow-vanishing");
    for index in 0..200 {
        std::fs::create_dir(scratch.vault().join(format!("folder{index}"))).unwrap();
    }
    let vault = std::fs::canonicalize(scratch.vault()).unwrap();
    let native = NativeReports::acting(&scratch.vault(), move |event| {
        if event.paths == [vault.join("gate")] && matches!(event.kind, notify::EventKind::Create(_))
        {
            overflow_the_queue(&vault);
        }
        event.need_rescan()
    });
    std::thread::scope(|scope| {
        // A timed-out delivery panics. Disconnect the writer on unwind too,
        // or the scope waits forever and hides the failed assertion.
        let (running, stopped) = std::sync::mpsc::channel::<()>();
        let vault = &native.vault;
        scope.spawn(move || {
            while let Err(std::sync::mpsc::TryRecvError::Empty) = stopped.try_recv() {
                for index in 0..20 {
                    let tree = vault.join(format!("folder{index}/brief"));
                    std::fs::create_dir_all(tree.join("a/b")).unwrap();
                    std::fs::remove_dir_all(&tree).unwrap();
                }
            }
        });
        for _ in 0..5 {
            std::fs::write(native.vault.join("gate"), b"").unwrap();
            native.acted();
            std::fs::remove_file(native.vault.join("gate")).unwrap();
        }
        drop(running);
    });
    let (_, errors) = native.up_to_now();
    assert!(errors.is_empty(), "{errors:?}");
    native.comes_to_cover("folder0/note.md");
}

/// **The watch limit met while the tree is watched again ends coverage**, as it
/// does for one new folder.
#[cfg(target_os = "linux")]
#[test]
fn an_overflow_that_meets_the_watch_limit_is_reported_and_then_an_error() {
    if !under_a_watch_limit(
        "watcher::an_overflow_that_meets_the_watch_limit_is_reported_and_then_an_error",
        1,
    ) {
        return;
    }
    let scratch = Scratch::new("overflow-limit");
    let vault = std::fs::canonicalize(scratch.vault()).unwrap();
    let native = NativeReports::acting(&scratch.vault(), move |event| {
        if event.paths == [vault.join("gate")] && matches!(event.kind, notify::EventKind::Create(_))
        {
            overflow_the_queue(&vault);
            std::fs::create_dir(vault.join("lost")).unwrap();
        }
        event.need_rescan()
    });
    std::fs::write(native.vault.join("gate"), b"").unwrap();
    native.acted();
    let (_, errors) = native.up_to_now();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        matches!(errors[0].kind, notify::ErrorKind::MaxFilesWatch),
        "{errors:?}"
    );
}
