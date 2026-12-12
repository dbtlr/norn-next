//! Eligibility observes accepted facts without consuming the heal or delivery.
//!
//! These bookkeeping and lifetime tests inject facts through `ingest` over real
//! polling subscriptions. Their synchronous baseline provides unchanged coverage;
//! native FSEvents may deliver setup/history facts even after becoming live.
//! Native delivery and synchronization contracts remain in `tests/watcher.rs`.
#![allow(clippy::disallowed_methods)]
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
    assert!(weak.upgrade().is_none(), "proof owns no watcher resources");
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
    assert!(watch.state.lock().unwrap().take_terminal().is_some());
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

#[test]
fn settle_barrier_answers_at_sentinel_and_disarms_on_expiry() {
    let (_lease, _scratch, watch) = fixture();
    let proof = watch.capture_build_authority(&[]).unwrap();
    let root = watch.covered_root().to_path_buf();
    let sentinel = root.join(".norn-settled-changes-case");
    let (reached, reaching) = mpsc::channel();
    watch
        .state
        .lock()
        .unwrap()
        .settle_barriers
        .push((sentinel.clone(), reached));
    ingest(
        &watch.state,
        Ok(Event::new(EventKind::Modify(ModifyKind::Data(
            notify::event::DataChange::Any,
        )))
        .add_path(root.join("changed.md"))),
    );
    assert!(reaching.try_recv().is_err());
    ingest(
        &watch.state,
        Ok(Event::new(EventKind::Create(CreateKind::File)).add_path(sentinel)),
    );
    reaching.try_recv().expect("sentinel answered barrier");
    assert!(watch.state.lock().unwrap().settle_barriers.is_empty());
    assert_eq!(proof.sequence(), 1, "sentinel must not record a root");

    let mut expired = 0;
    for _ in 0..50 {
        match proof.settle_changes(Duration::ZERO) {
            Err(WatchError::SynchronizationExpired) => expired += 1,
            Ok(()) => {}
            Err(other) => panic!("unexpected error: {other:?}"),
        }
        assert!(watch.state.lock().unwrap().settle_barriers.is_empty());
    }
    assert!(expired > 0);
    let leftover: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .filter(|name| name.to_string_lossy().starts_with(".norn-settled-changes"))
        .collect();
    assert!(leftover.is_empty(), "sentinels left behind: {leftover:?}");
}
