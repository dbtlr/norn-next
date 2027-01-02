//! Eligibility observes accepted facts without consuming the heal or delivery.
//!
//! These bookkeeping and lifetime tests inject facts through `ingest` over real
//! polling subscriptions. Their synchronous baseline provides unchanged coverage;
//! native FSEvents may deliver setup/history facts even after becoming live.
//! Native delivery and synchronization contracts remain in `tests/watcher.rs`.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]
use super::*;
use norn_testkit::{isolation, scratch::Scratch, wait::Budget};

/// Take the lease, exclusively, before creating the tree. Callers bind in this
/// order so the subscription and scratch tree drop before the lease is
/// released.
fn fixture() -> (isolation::Lease, Scratch, Subscription) {
    let lease = isolation::Lease::hold_exclusive(
        isolation::REAL_WATCHER,
        isolation::acquisition_budget(Budget::new(
            Duration::from_secs(15),
            Duration::from_millis(250),
        )),
    );
    let scratch = Scratch::under(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/guard-scratch"),
        "watch-observation",
    )
    .unwrap();
    let root = scratch.join("vault");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let schema = root.join("schema.yaml");
    std::fs::write(&schema, "version: 1\n").unwrap();
    #[cfg(feature = "induced-failure")]
    settle_prior_changes(scratch.root(), Duration::from_secs(5)).unwrap();
    let (watch, _) = watch_polling(&root, &schema, &[]).unwrap();
    watch.synchronize(Duration::from_secs(5)).unwrap();
    (lease, scratch, watch)
}

#[test]
fn observation_accepts_unchanged_coverage_and_never_recovers_after_a_held_fact() {
    let (_lease, _scratch, watch) = fixture();
    let root = watch.covered_root().to_path_buf();
    watch.begin_heal();
    let guard = watch
        .unchanged_observation()
        .expect("unchanged live watcher");
    assert!(watch.accepts_observation(&guard));
    assert!(guard.is_current());
    ingest(
        &watch.state,
        Ok(
            Event::new(EventKind::Access(notify::event::AccessKind::Read))
                .add_path(root.join("competing.md")),
        ),
    );
    ingest(
        &watch.state,
        Ok(Event::new(EventKind::Create(CreateKind::File)).add_path(root.join(".norn/tmp/shadow"))),
    );
    assert!(
        guard.is_current(),
        "accesses and excluded non-facts retain eligibility"
    );
    let (foreign, _) = super::watch_polling(&root, &root.join("schema.yaml"), &[]).unwrap();
    foreign.synchronize(Duration::from_secs(5)).unwrap();
    let foreign_guard = foreign.unchanged_observation().unwrap();
    assert!(!watch.accepts_observation(&foreign_guard));
    drop(foreign);
    assert!(
        !foreign_guard.is_current(),
        "a token owns no subscription lifetime"
    );

    // The callback's actual intake seam, before suppression or delivery.
    ingest(
        &watch.state,
        Ok(Event::new(EventKind::Create(CreateKind::File)).add_path(root.join("competing.md"))),
    );
    assert!(!watch.holds_a_settled_batch());
    assert!(
        !guard.is_current(),
        "an open heal holds this fact, not the slot"
    );
    assert!(watch.unchanged_observation().is_none());
    assert!(!watch.finish_heal().unwrap().is_empty());
    assert!(watch.try_recv().unwrap().is_none());
    assert!(
        !watch.accepts_observation(&guard),
        "draining cannot restore eligibility"
    );
    drop(watch);
    assert!(!guard.is_current());
}

#[test]
fn observation_stays_invalid_after_terminal_overflow_revision_exhaustion_and_root_loss() {
    let (_lease, _scratch, watch) = fixture();
    let root = watch.covered_root().to_path_buf();
    let schema = root.join("schema.yaml");

    // Backend loss + terminal consumption.
    watch.begin_heal();
    let guard = watch.unchanged_observation().unwrap();
    ingest(&watch.state, Err(notify::Error::generic("backend loss")));
    assert!(watch.finish_heal().is_err());
    assert!(!guard.is_current() && watch.unchanged_observation().is_none());

    // Overflow rescan and revision exhaustion both invalidate permanently.
    let (second, _) = super::watch_polling(&root, &schema, &[]).unwrap();
    second.synchronize(Duration::from_secs(5)).unwrap();
    second.begin_heal();
    let g2 = second.unchanged_observation().unwrap();
    ingest(
        &second.state,
        Ok(Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan)),
    );
    assert!(!g2.is_current());
    second.finish_heal().unwrap();
    assert!(second.unchanged_observation().is_none());

    let (rev_sub, _) = super::watch_polling(&root, &schema, &[]).unwrap();
    rev_sub.synchronize(Duration::from_secs(5)).unwrap();
    rev_sub.begin_heal();
    let g_rev = rev_sub.unchanged_observation().unwrap();
    rev_sub.state.lock().unwrap().observation_revision = Some(u64::MAX);
    ingest(
        &rev_sub.state,
        Ok(Event::new(EventKind::Any).add_path(root.join("changed.md"))),
    );
    assert!(!g_rev.is_current());
    rev_sub.finish_heal().unwrap();
    assert!(rev_sub.unchanged_observation().is_none());

    // Control loss and replaced root invalidate without recovery.
    let (mut third, _) = super::watch_polling(&root, &schema, &[]).unwrap();
    third.synchronize(Duration::from_secs(5)).unwrap();
    third.begin_heal();
    third.watcher.take();
    let g3 = third.unchanged_observation().unwrap();
    let moved = root.with_file_name("moved");
    std::fs::rename(&root, &moved).unwrap();
    assert!(!g3.is_current());
    std::fs::rename(&moved, &root).unwrap();
    assert!(!g3.is_current() && third.unchanged_observation().is_none());
    assert!(matches!(
        third.state(),
        SubscriptionState::Terminal(WatchError::CoverageLost(_))
    ));
    assert!(matches!(
        third.finish_heal(),
        Err(WatchError::CoverageLost(_))
    ));
}

#[test]
fn established_build_authority_survives_admin_close_owns_no_state_and_tracks_facts() {
    let (lease, scratch, watch) = fixture();
    watch.begin_heal();
    let proof = watch.capture_build_authority(&[]).unwrap();
    assert!(proof.check_root() && proof.admits());
    ingest(
        &watch.state,
        Ok(Event::new(EventKind::Create(CreateKind::File))
            .add_path(watch.covered_root().join("before-delivery.md"))),
    );
    assert!(!watch.holds_a_settled_batch());
    assert!(proof.admits() && proof.held_is_current());
    assert!(!watch.finish_heal().unwrap().is_empty());

    let proof2 = watch.capture_build_authority(&[]).unwrap();
    let weak = Arc::downgrade(&watch.state);
    drop(watch);
    // A close does not wait for the scan a poll is in, which holds the state
    // until it ends.
    let deadline = Instant::now() + Duration::from_secs(5);
    while weak.strong_count() > 0 {
        assert!(Instant::now() < deadline, "proof owns no watcher resources");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!proof2.admits() && proof2.held_is_current());
    proof2.invalidate();
    assert!(!proof2.held_is_current());

    drop(scratch);
    drop(lease);
    let (_lease2, _s2, watch2) = fixture();
    let proof3 = watch2.capture_build_authority(&[]).unwrap();
    ingest(
        &watch2.state,
        Err(notify::Error::generic("backend contradiction")),
    );
    drop(watch2);
    assert!(!proof3.held_is_current());
}

#[test]
fn build_authority_checks_separate_root_io_from_admission_and_never_recover() {
    let (_lease, _scratch, mut watch) = fixture();
    watch.begin_heal();
    watch.watcher.take();
    let proof = watch.capture_build_authority(&[]).unwrap();
    let root = watch.covered_root().to_path_buf();
    let moved = root.with_file_name("moved-for-proof");
    let account = watch.state.lock().unwrap();
    std::fs::rename(&root, &moved).unwrap();
    assert!(proof.admits());
    drop(account);
    assert!(!proof.check_root());
    std::fs::rename(&moved, &root).unwrap();
    assert!(!proof.check_root() && !proof.held_is_current());
    assert!(watch.capture_build_authority(&[]).is_none());
    assert!(matches!(
        watch.finish_heal(),
        Err(WatchError::CoverageLost(_))
    ));
}

#[test]
fn build_authority_withdrawal_wakes_waiters_and_successor_capture_supersedes() {
    struct Signal {
        notified: Mutex<bool>,
        changed: Condvar,
    }
    impl std::task::Wake for Signal {
        fn wake(self: Arc<Self>) {
            self.wake_by_ref();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            *self.notified.lock().unwrap() = true;
            self.changed.notify_all();
        }
    }
    struct Observer(std::sync::atomic::AtomicUsize);
    impl BuildObserver for Observer {
        fn recorded(&self, _: u64) {}
        fn withdrawn(&self, _: BuildWithdrawal) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    let (_lease, _scratch, watch) = fixture();
    let first = watch.capture_build_authority(&[]).unwrap();
    let observer = Arc::new(Observer(std::sync::atomic::AtomicUsize::new(0)));
    first.observe(observer.clone());
    let signal = Arc::new(Signal {
        notified: Mutex::new(false),
        changed: Condvar::new(),
    });
    let waker = std::task::Waker::from(Arc::clone(&signal));
    first.register_waker(&waker);

    // Successor capture supersedes and wakes predecessor without notifying its observer as withdrawal.
    let second = watch.capture_build_authority(&[]).unwrap();
    assert!(!first.admits() && !first.held_is_current());
    assert!(*signal.notified.lock().unwrap());
    assert_eq!(observer.0.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(second.admits());
    first.invalidate();
    assert!(second.held_is_current());

    // Racing registration with invalidation never loses a wake.
    *signal.notified.lock().unwrap() = false;
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            barrier.wait();
            second.register_waker(&waker);
        });
        barrier.wait();
        second.invalidate();
    });
    assert!(*signal.notified.lock().unwrap());
}

#[test]
fn capture_refuses_terminal_rootless_taken_failure_and_dead_coalescer() {
    let (lease, scratch, mut watch) = fixture();
    watch.state.lock().unwrap().coalescer_died = true;
    assert!(watch.capture_build_authority(&[]).is_none());
    watch.state.lock().unwrap().coalescer_died = false;

    ingest(&watch.state, Err(notify::Error::generic("backend failure")));
    tests::wake_and_wait_for_terminal_send(&watch);
    assert!(watch.capture_build_authority(&[]).is_none());
    watch.close_owned().unwrap();
    drop(watch);
    drop(scratch);
    drop(lease);

    let (_lease2, _scratch2, mut watch2) = fixture();
    let proof = watch2.capture_build_authority(&[]).unwrap();
    watch2.close_owned().unwrap();
    assert!(watch2.capture_build_authority(&[]).is_none());
    assert!(proof.held_is_current());
}

#[test]
fn leaf_roots_retirement_and_fact_cap_behave_as_specified() {
    let (_lease, _scratch, watch) = fixture();
    watch.begin_heal();
    // Pre-capture and post-retirement facts are not recorded.
    ingest(
        &watch.state,
        Ok(Event::new(EventKind::Create(CreateKind::File))
            .add_path(watch.covered_root().join("pre.md"))),
    );
    let retired = watch.capture_build_authority(&[]).unwrap();
    assert_eq!(retired.sequence(), 0);
    retired.retire();
    ingest(
        &watch.state,
        Ok(Event::new(EventKind::Create(CreateKind::File))
            .add_path(watch.covered_root().join("post.md"))),
    );
    assert_eq!(retired.sequence(), 0);

    // Only file create/remove/data kinds record leaf roots (beneath == false).
    for (kind, beneath) in [
        (EventKind::Create(CreateKind::File), false),
        (EventKind::Remove(notify::event::RemoveKind::File), false),
        (
            EventKind::Modify(ModifyKind::Data(notify::event::DataChange::Any)),
            false,
        ),
        (EventKind::Create(CreateKind::Folder), true),
        (
            EventKind::Modify(ModifyKind::Metadata(notify::event::MetadataKind::Any)),
            true,
        ),
        (EventKind::Modify(ModifyKind::Name(RenameMode::Any)), true),
    ] {
        let proof = watch.capture_build_authority(&[]).unwrap();
        ingest(
            &watch.state,
            Ok(Event::new(kind).add_path(watch.covered_root().join("note.md"))),
        );
        proof.visit_roots(|seq, roots| {
            let roots: Vec<_> = roots.collect();
            assert_eq!((seq, roots.len(), roots[0].3), (1, 1, beneath));
        });
    }

    // Exceeding BUILD_FACT_CAP withdraws authority and caps stored roots at 1024.
    let capped = watch.capture_build_authority(&[]).unwrap();
    for n in 0..=super::build_authority::BUILD_FACT_CAP {
        ingest(
            &watch.state,
            Ok(Event::new(EventKind::Create(CreateKind::File))
                .add_path(watch.covered_root().join(format!("fact-{n}.md")))),
        );
    }
    assert!(!capped.admits());
    capped.visit_roots(|_, roots| assert_eq!(roots.count(), 1024));
}

#[test]
fn control_schema_coverage_loss_and_widening_heal_merge_withdraw_authority() {
    let (_lease, _scratch, watch) = fixture();
    watch.begin_heal();
    let control = watch
        .state
        .lock()
        .unwrap()
        .normalizer
        .normalize(Path::new("control.yaml"))
        .unwrap();
    let p_ctrl = watch.capture_build_authority(&[control]).unwrap();
    ingest(
        &watch.state,
        Ok(Event::new(EventKind::Create(CreateKind::File))
            .add_path(watch.covered_root().join("control.yaml"))),
    );
    assert!(!p_ctrl.admits());

    let p_schema = watch.capture_build_authority(&[]).unwrap();
    watch.state.lock().unwrap().rescan(RescanScope::Schema);
    assert!(!p_schema.admits());

    // Widening heal merge withdraws live build authority.
    {
        let mut state = watch.state.lock().unwrap();
        let mut batch = Batch::default();
        for index in 0..DIRTY_ROOT_CAP {
            batch.note_vault_root(
                state
                    .normalizer
                    .normalize(Path::new(&format!("old{index}.md")))
                    .unwrap(),
                Spelling::Rendered,
            );
        }
        state.unplaced = Some(batch);
    }
    let p_wide = watch.capture_build_authority(&[]).unwrap();
    ingest(
        &watch.state,
        Ok(Event::new(EventKind::Create(CreateKind::File))
            .add_path(watch.covered_root().join("new.md"))),
    );
    assert!(p_wide.admits());
    let batch = watch.finish_heal().unwrap();
    assert!(batch.rescans().contains(&RescanScope::Vault));
    assert!(!p_wide.held_is_current());
}

#[test]
fn take_build_roots_mark_derived_control_retention_and_directory_absorption() {
    let (_lease, _scratch, watch) = fixture();
    assert!(watch.take_build_roots().is_none());
    watch.begin_heal();
    let control = watch
        .normalize_build_control(Path::new("config.toml"))
        .unwrap();
    ingest(
        &watch.state,
        Ok(Event::new(EventKind::Create(CreateKind::File))
            .add_path(watch.covered_root().join("config.toml"))),
    );
    let authority = watch.capture_build_authority(&[control]).unwrap();
    assert!(authority.admits());
    assert!(
        watch.take_build_roots().is_none(),
        "pre-capture control root stays for reconcile"
    );
    assert!(!watch.finish_heal().unwrap().is_empty());

    // Sequence-bounded mark_derived, directory absorption, and rescan retention.
    watch.begin_heal();
    let authority = watch.capture_build_authority(&[]).unwrap();
    let file_event = || {
        Event::new(EventKind::Create(CreateKind::File))
            .add_path(watch.covered_root().join("fresh.md"))
    };
    ingest(&watch.state, Ok(file_event()));
    let taken = watch.take_build_roots().unwrap();
    assert_eq!(taken.roots.len(), 1);
    assert_eq!(taken.through, authority.sequence());
    assert!(watch.take_build_roots().is_none());
    ingest(&watch.state, Ok(file_event()));
    authority.mark_derived(&taken.roots, taken.through);
    authority.visit_roots(|_, roots| {
        let (_, reported, underived, _) = roots.next().unwrap();
        assert!(reported > taken.through && underived == Some(taken.through + 1));
    });
    let taken2 = watch.take_build_roots().unwrap();
    authority.mark_derived(&taken2.roots, taken2.through);
    authority.visit_roots(|_, mut roots| {
        assert!(Iterator::all(&mut roots, |(_, _, owed, _)| owed.is_none()));
    });

    // Deriving a directory satisfies absorbed child reports.
    for (path, kind) in [
        ("folder", EventKind::Create(CreateKind::Folder)),
        ("folder/note.md", EventKind::Create(CreateKind::File)),
    ] {
        ingest(
            &watch.state,
            Ok(Event::new(kind).add_path(watch.covered_root().join(path))),
        );
    }
    let dir_taken = watch.take_build_roots().unwrap();
    assert_eq!(dir_taken.roots.len(), 1);
    authority.mark_derived(&dir_taken.roots, dir_taken.through);
    authority.visit_roots(|_, mut roots| {
        assert!(Iterator::all(&mut roots, |(_, _, owed, _)| owed.is_none()));
    });
    assert!(watch.finish_heal().unwrap().is_empty());

    watch.begin_heal();
    watch.state.lock().unwrap().rescan(RescanScope::Vault);
    assert!(watch.take_build_roots().is_none());
    assert!(!watch.finish_heal().unwrap().is_empty());
}

/// The names in `root` that begin as a marker's does.
fn markers(root: &Path) -> Vec<String> {
    std::fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".norn-received-"))
        .collect()
}

/// End the polling, and wait until the scan it may be in has ended.
fn end_polling(watch: &mut Subscription) {
    let held = Arc::strong_count(&watch.state);
    watch.watcher.take();
    // What a poll calls back with holds the state until its thread ends.
    let deadline = Instant::now() + Duration::from_secs(5);
    while Arc::strong_count(&watch.state) == held {
        assert!(Instant::now() < deadline, "the poll goes on");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// **A marker is a proof and never a fact.** Its own reports record nothing, and
/// a wait that ran out leaves neither the marker nor a mark for it behind.
#[test]
fn a_marker_is_recorded_nowhere_and_gone_on_every_way_out() {
    let (_lease, _scratch, mut watch) = fixture();
    let proof = watch.capture_build_authority(&[]).unwrap();
    let root = watch.covered_root().to_path_buf();
    watch
        .receive_all(Duration::from_secs(5), &|| false)
        .expect("a live watcher receives what was made before");
    // A fast scan can receive a marker before the time or the caller is asked.
    for (within, stopped) in [(Duration::ZERO, false), (Duration::from_secs(5), true)] {
        let ended = watch.receive_all(within, &|| stopped);
        assert!(matches!(ended, Ok(()) | Err(Unreceived::Late)), "{ended:?}");
    }
    watch
        .receive_all(Duration::from_secs(5), &|| false)
        .expect("the reports of the earlier removals are in");
    assert_eq!(proof.sequence(), 0, "a marker must not record a root");
    assert!(watch.take_observed().unwrap().is_empty());

    // With no scan to come, only the time or the caller ends a wait.
    end_polling(&mut watch);
    assert_eq!(
        watch.receive_all(Duration::ZERO, &|| false),
        Err(Unreceived::Late)
    );
    assert_eq!(
        watch.receive_all(Duration::from_secs(5), &|| true),
        Err(Unreceived::Late)
    );
    assert!(watch.state.lock().unwrap().marks.is_empty());
    assert!(markers(&root).is_empty(), "{:?}", markers(&root));
}

/// **What proves a poll is the end of a scan that began after the call**, for
/// every path it watches: neither the marker's report nor the end of the scan
/// that was running is enough. Within a delivery, the delivery's end is.
#[test]
fn only_the_end_of_a_later_scan_or_of_the_delivery_receives_a_marker() {
    let (_lease, _scratch, watch) = fixture();
    let path = watch.covered_root().join(".norn-received-case");
    let created = EventKind::Create(CreateKind::File);
    let removed = EventKind::Remove(notify::event::RemoveKind::File);
    let changed = EventKind::Modify(ModifyKind::Any);
    let since = Instant::now();
    let before = since - Duration::from_millis(1);
    let after = since + Duration::from_millis(1);
    let received = |order, removal, told: &dyn Fn(&mut State)| {
        let mut state = watch.state.lock().unwrap();
        state.order = order;
        state.marks = vec![received::Mark::at(&path, since, removal)];
        told(&mut state);
        state.marks.pop().unwrap().is_received()
    };
    use received::Order::{Kept, Scans, WithinDeliveries};
    let reported = |state: &mut State| state.note_marker(&path, created);
    assert!(received(Kept, false, &reported));
    assert!(!received(Scans, false, &reported));
    assert!(!received(Scans, false, &|state| {
        reported(state);
        state.note_end(Some(before));
    }));
    assert!(!received(Scans, false, &|state| state.note_end(Some(after))));
    assert!(received(Scans, false, &|state| {
        reported(state);
        state.note_end(Some(before));
        state.note_end(Some(after));
    }));
    // The removal of a marker of the same name, which a stopped process left, is
    // no report of the new one. A poll can see the two as one file that changed.
    for order in [Kept, Scans, WithinDeliveries] {
        for (report, counts) in [(removed, false), (changed, true)] {
            let told = received(order, false, &|state| {
                state.note_marker(&path, report);
                state.note_end((order == Scans).then_some(after));
            });
            assert_eq!(told, counts, "{order:?} {report:?}");
        }
    }
    assert!(!received(WithinDeliveries, false, &reported));
    assert!(received(WithinDeliveries, false, &|state| {
        reported(state);
        state.note_end(None);
    }));
    // A repeated report of the creation is not the removal's.
    assert!(!received(WithinDeliveries, true, &|state| {
        reported(state);
        state.note_end(None);
    }));
    assert!(received(WithinDeliveries, true, &|state| {
        state.note_marker(&path, removed);
        state.note_end(None);
    }));
}

/// **A lost watcher ends the wait at once**, with its own cause, and so does one
/// lost before the wait began.
#[test]
fn a_failure_of_the_watcher_ends_the_wait_at_once() {
    let (_lease, _scratch, mut watch) = fixture();
    let root = watch.covered_root().to_path_buf();
    // No scan is to come and receive the marker, so only the failure ends the
    // wait.
    end_polling(&mut watch);
    let began = Instant::now();
    // A heal window holds the coalescer off the failure, so that the wait reads
    // it still recorded and not yet taken.
    watch.begin_heal();
    let (state, control, anchor) = (&watch.state, &watch.control, &watch.root_anchor);
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            received::Receiving::begin(state, control, anchor, Duration::from_secs(30))?
                .wait(&|| false)
        });
        while state.lock().unwrap().marks.is_empty() {
            std::thread::yield_now();
        }
        ingest(
            &watch.state,
            Err(notify::Error::generic("the case ends it")),
        );
        let ended = waiting.join().unwrap();
        assert!(
            matches!(&ended, Err(Unreceived::Lost(WatchError::Backend(why))) if why.contains("the case")),
            "{ended:?}"
        );
    });
    let again = watch.receive_all(Duration::from_secs(30), &|| false);
    assert!(matches!(again, Err(Unreceived::Lost(_))), "{again:?}");
    assert!(began.elapsed() < Duration::from_secs(10));
    assert!(markers(&root).is_empty());
}

/// **The backend's handler records a failure before it publishes it**, and the
/// coalescer can take it in between. A wait that looks then answers the
/// failure's own cause, and so do control and the stream after it.
#[test]
fn a_wait_begun_after_a_failure_is_taken_and_before_it_is_published_answers_its_cause() {
    let (_lease, _scratch, watch) = fixture();
    let cause = ingest(
        &watch.state,
        Err(notify::Error::generic("the case ends it")),
    )
    .expect("a failure is terminal");
    // The handler's wake, without its publication: the gap stays open.
    tests::wake_and_wait_for_terminal_send(&watch);
    assert_eq!(watch.state(), SubscriptionState::Live);

    assert_eq!(
        watch.receive_all(Duration::from_secs(30), &|| false),
        Err(Unreceived::Lost(cause.clone()))
    );
    assert_eq!(watch.state(), SubscriptionState::Terminal(cause.clone()));
    assert_eq!(watch.try_recv(), Err(cause));
}

/// A root lifecycle report establishes loss even if the directory stands
/// again when a caller looks. The queued error can predate that report.
#[test]
fn confirmed_loss_outranks_a_backend_symptom_in_either_order_across_publication() {
    for loss_first in [true, false] {
        for published in [false, true] {
            let (_lease, _scratch, mut watch) = fixture();
            end_polling(&mut watch);
            let root = watch.covered_root().to_owned();
            let loss = WatchError::CoverageLost(root.clone());
            let symptom = Err(notify::Error::generic("backend symptom"));
            let removed =
                Ok(Event::new(EventKind::Remove(notify::event::RemoveKind::Folder)).add_path(root));
            let (first, later) = if loss_first {
                (removed, symptom)
            } else {
                (symptom, removed)
            };
            let taken = ingest(&watch.state, first).unwrap();
            tests::wake_and_wait_for_terminal_send(&watch);
            if published {
                publish_control(&watch.control, SubscriptionState::Terminal(taken.clone()));
            }
            assert_eq!(ingest(&watch.state, later), Some(loss.clone()));
            assert_eq!(
                watch.receive_all(Duration::from_secs(5), &|| false),
                Err(Unreceived::Lost(loss.clone()))
            );
            publish_control(&watch.control, SubscriptionState::Terminal(taken));
            assert_eq!(watch.state(), SubscriptionState::Terminal(loss.clone()));
            // Even a real accumulation cannot make a failed watch complete.
            ingest(
                &watch.state,
                Ok(Event::new(EventKind::Create(CreateKind::File))
                    .add_path(watch.covered_root().join("pending.md"))),
            );
            assert_eq!(watch.take_observed(), Err(loss.clone()));
            assert_eq!(watch.try_recv(), Err(loss));
            assert_eq!(watch.finish_heal(), Ok(Batch::default()));
            assert_eq!(
                watch.try_recv(),
                Err(WatchError::Backend("watcher stopped".into()))
            );
        }
    }
}

#[test]
fn receiving_a_backend_error_does_not_acknowledge_a_later_root_loss() {
    let (_lease, scratch, mut watch) = fixture();
    let proof = watch.capture_build_authority(&[]).unwrap();
    end_polling(&mut watch);
    let cause = ingest(&watch.state, Err(notify::Error::generic("backend error"))).unwrap();
    tests::wake_and_wait_for_terminal_send(&watch);
    assert_eq!(watch.try_recv(), Err(cause));
    assert_eq!(watch.finish_heal(), Ok(Batch::default()));

    let root = watch.covered_root();
    let moved = scratch.join("moved");
    std::fs::rename(root, &moved).unwrap();
    assert!(!proof.check_root());
    std::fs::rename(&moved, root).unwrap();
    let loss = WatchError::CoverageLost(root.to_owned());
    assert_eq!(watch.state(), SubscriptionState::Terminal(loss.clone()));
    assert_eq!(watch.take_observed(), Err(loss));
    assert_eq!(
        watch.try_recv(),
        Err(WatchError::Backend("watcher stopped".into()))
    );
}

#[test]
fn an_unreadable_anchor_cannot_hide_an_unpublished_failure() {
    let (_lease, scratch, first) = fixture();
    drop(first);
    let parent = scratch.join("registered-parent");
    let moved = scratch.join("moved-parent");
    std::fs::create_dir(&parent).unwrap();
    std::os::unix::fs::symlink(scratch.join("vault"), parent.join("vault")).unwrap();
    let (mut watch, _) = watch_polling(
        &parent.join("vault"),
        &scratch.join("vault/schema.yaml"),
        &[],
    )
    .unwrap();
    watch.synchronize(Duration::from_secs(5)).unwrap();
    end_polling(&mut watch);
    let cause = ingest(
        &watch.state,
        Err(notify::Error::generic("first backend error")),
    )
    .unwrap();
    tests::wake_and_wait_for_terminal_send(&watch);
    assert_eq!(watch.state(), SubscriptionState::Live);
    std::fs::rename(&parent, &moved).unwrap();
    std::fs::write(&parent, "no directory").unwrap();
    assert!(matches!(
        watch.root_anchor.check(),
        Err(WatchError::Backend(_))
    ));
    assert_eq!(watch.take_observed(), Err(cause.clone()));
    assert_eq!(
        watch.receive_all(Duration::from_secs(5), &|| false),
        Err(Unreceived::Lost(cause.clone()))
    );
    std::fs::remove_file(&parent).unwrap();
    std::fs::rename(&moved, &parent).unwrap();
    publish_control(&watch.control, SubscriptionState::Terminal(cause.clone()));
    assert_eq!(watch.state(), SubscriptionState::Terminal(cause.clone()));
    assert_eq!(watch.try_recv(), Err(cause));
    assert_eq!(watch.finish_heal(), Ok(Batch::default()));
}

#[test]
fn synchronization_sends_root_loss_even_without_a_backend_report() {
    let (_lease, scratch, mut watch) = fixture();
    end_polling(&mut watch);
    let root = watch.covered_root();
    std::fs::rename(root, scratch.join("moved")).unwrap();
    let loss = WatchError::CoverageLost(root.to_owned());
    assert_eq!(watch.synchronize(Duration::ZERO), Err(loss.clone()));
    tests::wait_for_terminal_send(&watch);
    assert_eq!(watch.try_recv(), Err(loss));
}

#[test]
fn synchronization_and_stream_keep_the_first_failure_across_expiry() {
    use super::faults::{Answer, Stage};

    let (_lease, scratch, first) = fixture();
    drop(first);
    let root = scratch.join("vault");
    for expired_first in [false, true] {
        let (mut watch, _) = establish(
            &root,
            &root.join("schema.yaml"),
            &[],
            true,
            WatchFaults::at(&[(Stage::Barrier, Answer::Expires)]),
        )
        .unwrap();
        end_polling(&mut watch);
        let failure =
            || ingest(&watch.state, Err(notify::Error::generic("stream failed"))).unwrap();
        let expected = if expired_first {
            assert_eq!(
                watch.synchronize(Duration::ZERO),
                Err(WatchError::SynchronizationExpired)
            );
            WatchError::SynchronizationExpired
        } else {
            failure()
        };
        tests::wake_and_wait_for_terminal_send(&watch);
        if expired_first {
            assert_eq!(failure(), expected);
        }
        assert_eq!(watch.synchronize(Duration::ZERO), Err(expected.clone()));
        assert_eq!(watch.state(), SubscriptionState::Terminal(expected.clone()));
        assert_eq!(watch.take_observed(), Err(expected.clone()));
        assert_eq!(watch.try_recv(), Err(expected));
        assert_eq!(watch.finish_heal(), Ok(Batch::default()));
    }
}

/// A coalescer that died with no failure recorded leaves no cause to answer, so
/// the wait says only that the watcher stopped.
#[test]
fn a_wait_over_a_dead_coalescer_with_no_failure_answers_a_stopped_watcher() {
    let (_lease, _scratch, watch) = fixture();
    watch.state.lock().unwrap().coalescer_died = true;
    assert_eq!(
        watch.receive_all(Duration::from_secs(30), &|| false),
        Err(Unreceived::Lost(WatchError::Backend(
            "watcher stopped".into()
        )))
    );
}

/// **A leftover marker goes, and nothing else does**: not a young one, not a
/// name a person could have thought of, and not a marker's name on a file that
/// holds something or is no file.
#[test]
fn a_sweep_removes_an_old_empty_marker_and_nothing_else() {
    let (_lease, _scratch, watch) = fixture();
    let root = watch.covered_root().to_path_buf();
    let [old, young, full, folder, link] = std::array::from_fn(|_| received::marker_name());
    let similar = [
        ".norn-received-".to_string(),
        ".norn-received-notes".to_string(),
        ".norn-received-4821-0".to_string(),
        ".norn-received-4821-0-0123456789abcdef".to_string(),
        format!("{old}.md"),
        old[1..].to_string(),
    ];
    let aged = |name: &str, text: &str| {
        let path = root.join(name);
        std::fs::write(&path, text).unwrap();
        std::fs::File::open(&path)
            .unwrap()
            .set_modified(
                std::time::SystemTime::now()
                    - crate::SHADOW_AGE_THRESHOLD
                    - Duration::from_secs(60),
            )
            .unwrap();
    };
    aged(&old, "");
    aged(&full, "a person's words");
    similar.iter().for_each(|name| aged(name, ""));
    std::fs::write(root.join(&young), "").unwrap();
    std::fs::create_dir(root.join(&folder)).unwrap();
    std::os::unix::fs::symlink("nowhere", root.join(&link)).unwrap();

    let stranger = Identity {
        ino: watch.root_identity().ino + 1,
        ..watch.root_identity()
    };
    assert_eq!(sweep_markers(&root, stranger).removed, 0, "another root");
    let swept = sweep_markers(&root, watch.root_identity());
    assert_eq!((swept.removed, swept.left), (1, 4), "{:?}", markers(&root));
    assert!(!root.join(&old).exists());
    for name in similar.iter().chain([&young, &full, &folder, &link]) {
        assert!(root.join(name).symlink_metadata().is_ok(), "{name} went");
    }
}
