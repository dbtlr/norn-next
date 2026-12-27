//! The background scheduler's lifecycle cases: claim-bound maintenance starts
//! at a wake or a deadline and never at a watcher poll, a due slice over a
//! held claim starts at the claim's release, an entry without coverage keeps
//! no clock, and a maintenance leg ends within its budget plus one unit.
//!
//! The hosts here run no ambient dispatcher tick inside a case — their watcher
//! poll is a minute away — so anything that ran did so without one.

use super::*;

/// A host over one vault whose dispatcher ticks once a minute, running each
/// maintenance leg under `budget`, holding the vault `Ready` and quiet: the
/// attach's leg has ended and the scheduler has answered its wakes.
fn a_ready_vault_under(
    ops: &Arc<FakeOps>,
    budget: Duration,
) -> (Host<Arc<FakeOps>>, VaultName, DemandLease<Arc<FakeOps>>) {
    let name = VaultName::new("notes").unwrap();
    let host = Host::new(
        Roots::Absent(&[&name]).registry(),
        Arc::clone(ops),
        LifecyclePolicy {
            background_turn_budget: budget,
            ..no_ambient_poll_policy(1)
        },
    )
    .unwrap();
    let lease = host.demand(&name).unwrap();
    wait_for_state(&host, &name, TrustState::Ready);
    wait_for_a_quiet_entry(&host, &name);
    (host, name, lease)
}

fn a_ready_vault(ops: &Arc<FakeOps>) -> (Host<Arc<FakeOps>>, VaultName, DemandLease<Arc<FakeOps>>) {
    a_ready_vault_under(ops, crate::BACKGROUND_TURN_BUDGET)
}

/// Wait until the fake has run `count` maintenance legs.
fn wait_for_maintenances(ops: &FakeOps, count: usize) {
    wait_until(
        "the maintenance legs to run",
        lifecycle_wait_budget(),
        || {
            let ran = ops.maintenances.load(Ordering::SeqCst);
            if ran >= count {
                Observed::Met(())
            } else {
                Observed::pending(format!("{ran} of {count} maintenance legs ran"))
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
}

/// Wait until the scheduler has marked `name` as owing maintenance.
fn wait_for_the_mark(host: &Host<Arc<FakeOps>>, name: &VaultName) {
    let entry = host.shared.entries.get(name).unwrap();
    wait_until(
        "the scheduler to mark the entry",
        lifecycle_wait_budget(),
        || {
            if entry.gate.lock().unwrap().claim.owes_maintenance() {
                Observed::Met(())
            } else {
                Observed::pending("the entry is not marked")
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
}

/// **Owed maintenance starts at its wake and periodic clocks fire on successive
/// deadlines, all without watcher poll ticks.**
#[test]
fn owed_maintenance_and_periodic_deadlines_run_without_poll_ticks() {
    // Flagged maintenance starts on wake.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        arrange_for(&ops.maintenance_due_at, &name);
        host.wake_background();
        wait_for_maintenances(&ops, 1);
        drop((lease, host));
    }

    // Periodic clock starts maintenance at its deadline without a wake.
    {
        let ops = Arc::new(FakeOps::default());
        *ops.maintenance_period.lock().unwrap() = Some(Duration::from_millis(250));
        let (host, _name, lease) = a_ready_vault(&ops);
        wait_for_maintenances(&ops, 1);
        assert!(
            host.scheduler_reading().deadlines >= 1,
            "the leg started without the scheduler reaching a deadline"
        );
        drop((lease, host));
    }

    // Subsequent deadlines after attach continue to trigger maintenance legs.
    {
        let ops = Arc::new(FakeOps::default());
        *ops.maintenance_period.lock().unwrap() = Some(Duration::from_millis(30));
        let (host, _name, lease) = a_ready_vault(&ops);
        wait_for_maintenances(&ops, 3);
        drop((lease, host));
    }
}

/// **A watcher poll never schedules a maintenance leg.** The entry owes
/// maintenance and nothing has announced it. A poll that reports nothing
/// takes the claim and gives it back with nothing scheduled, and a poll
/// carrying facts schedules their reconcile; only the scheduler's wake
/// starts the maintenance.
#[test]
fn a_watcher_poll_never_schedules_a_maintenance_leg() {
    let ops = Arc::new(FakeOps::default());
    let (host, name, lease) = a_ready_vault(&ops);
    wait_for_no_claim(&host, &name);
    arrange_for(&ops.maintenance_due_at, &name);

    poll_watchers(&host.shared);
    wait_for_no_claim(&host, &name);
    assert_eq!(
        ops.maintenances.load(Ordering::SeqCst),
        0,
        "a poll that reported nothing scheduled maintenance"
    );

    ops.off_thread_fact_poll_batches.store(1, Ordering::SeqCst);
    poll_watchers(&host.shared);
    wait_until(
        "the polled facts to be reconciled",
        lifecycle_wait_budget(),
        || {
            if ops.reconciles.load(Ordering::SeqCst) >= 1 {
                Observed::Met(())
            } else {
                Observed::pending("no reconcile ran")
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
    // The reconcile's end hands the claim on to the maintenance it found
    // due, so maintenance follows the facts' reconcile rather than leading.
    wait_for_maintenances(&ops, 1);
    assert_eq!(
        ops.reconcile_and_maintenance_order.lock().unwrap()[..2],
        ["reconcile", "maintenance"],
        "the poll's reconcile was not the first leg"
    );
    drop((lease, host));
}

/// **A held claim marks due maintenance without spinning, starts it on release,
/// and an ask finding nothing due clears the mark so the next deadline runs.**
#[test]
fn held_claim_marks_entry_without_spinning_and_starts_at_release() {
    // Flagged maintenance over a held apply claim is marked and runs at release.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.block_apply.store(true, Ordering::SeqCst);
        let pending = host
            .admit_apply(
                &name,
                norn_wire::Verb::Apply,
                norn_wire::PlanDocument::resolved(an_empty_plan(&name)),
            )
            .expect("admitted");
        wait_for_flag("apply_started", &ops.apply_started);

        arrange_for(&ops.maintenance_due_at, &name);
        host.wake_background();
        wait_for_the_mark(&host, &name);
        assert_eq!(
            ops.maintenances.load(Ordering::SeqCst),
            0,
            "maintenance ran under a claim the apply holds"
        );

        ops.apply_release.store(true, Ordering::SeqCst);
        pending.wait().expect("the apply applied");
        wait_for_maintenances(&ops, 1);
        drop((lease, host));
    }

    // A due clock over a held claim marks once without spinning.
    {
        let ops = Arc::new(FakeOps::default());
        *ops.maintenance_period.lock().unwrap() = Some(Duration::from_millis(300));
        let (host, name, lease) = a_ready_vault(&ops);
        ops.block_apply.store(true, Ordering::SeqCst);
        let pending = host
            .admit_apply(
                &name,
                norn_wire::Verb::Apply,
                norn_wire::PlanDocument::resolved(an_empty_plan(&name)),
            )
            .expect("admitted");
        wait_for_flag("apply_started", &ops.apply_started);
        wait_for_the_mark(&host, &name);
        let marked = host.scheduler_reading();
        thread::sleep(Duration::from_millis(50));
        let held = host.scheduler_reading();
        assert_eq!(
            held, marked,
            "the scheduler asked again while nothing woke it and the entry was marked"
        );
        assert!(
            held.asks <= held.wakes + held.deadlines,
            "the scheduler asked more often than it was woken or reached a deadline: {held:?}"
        );

        ops.apply_release.store(true, Ordering::SeqCst);
        pending.wait().expect("the apply applied");
        wait_for_maintenances(&ops, 1);
        let ended = host.scheduler_reading();
        assert!(
            ended.asks <= ended.wakes + ended.deadlines,
            "the scheduler asked more often than it was woken or reached a deadline: {ended:?}"
        );
        drop((lease, host));
    }

    // An ask finding nothing due clears the mark and restores deadline scheduling.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        wait_for_no_claim(&host, &name);
        let entry = host.shared.entries.get(&name).unwrap();
        {
            let mut state = entry.gate.lock().unwrap();
            state.claim.mark_owing_maintenance();
            *ops.maintenance_clock.lock().unwrap() =
                Some(Instant::now() + Duration::from_millis(500));
        }
        let deadlines = host.scheduler_reading().deadlines;
        host.wake_background();
        wait_until("the ask to clear the mark", lifecycle_wait_budget(), || {
            if entry.gate.lock().unwrap().claim.owes_maintenance() {
                Observed::pending("the entry is still marked")
            } else {
                Observed::Met(())
            }
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
        assert_eq!(ops.maintenances.load(Ordering::SeqCst), 0);

        wait_for_maintenances(&ops, 1);
        assert!(
            host.scheduler_reading().deadlines > deadlines,
            "the maintenance started without the entry's deadline being reached"
        );
        drop((lease, host));
    }
}

/// **Detached and releasing entries keep no deadlines and receive no maintenance.**
#[test]
fn detached_and_releasing_entries_keep_no_deadlines_or_maintenance() {
    // Detached entry drops its clock and schedules nothing.
    {
        let ops = Arc::new(FakeOps::default());
        *ops.maintenance_period.lock().unwrap() = Some(Duration::from_millis(100));
        let (host, name, lease) = a_ready_vault(&ops);
        wait_for_maintenances(&ops, 1);
        drop(lease);
        host.reap_idle(Instant::now() + Duration::from_secs(61))
            .unwrap();
        wait_for_state(&host, &name, TrustState::Unattached);
        let before = host.scheduler_reading().asks;
        host.wake_background();
        wait_until(
            "the scheduler to ask after the release",
            lifecycle_wait_budget(),
            || {
                let reading = host.scheduler_reading();
                if reading.asks > before {
                    Observed::Met(())
                } else {
                    Observed::pending(format!("{reading:?}"))
                }
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));
        let detached = || {
            (
                ops.maintenances.load(Ordering::SeqCst),
                host.scheduler_reading().deadlines,
            )
        };
        let at_detach = detached();
        thread::sleep(Duration::from_millis(250));
        assert_eq!(
            detached(),
            at_detach,
            "a detached entry kept a deadline or ran maintenance"
        );
        drop(host);
    }

    // Release in flight marks and then clears without running maintenance.
    {
        let ops = Arc::new(FakeOps::default());
        *ops.maintenance_period.lock().unwrap() = Some(Duration::from_millis(300));
        let (host, name, lease) = a_ready_vault(&ops);
        drop(lease);
        ops.block_detach.store(true, Ordering::SeqCst);
        host.reap_idle(Instant::now() + Duration::from_secs(61))
            .unwrap();
        wait_for_flag("detach_started", &ops.detach_started);
        wait_for_the_mark(&host, &name);
        ops.detach_release.store(true, Ordering::SeqCst);
        wait_for_state(&host, &name, TrustState::Unattached);
        let entry = host.shared.entries.get(&name).unwrap();
        wait_until(
            "the release's wake to clear the mark",
            lifecycle_wait_budget(),
            || {
                if entry.gate.lock().unwrap().claim.owes_maintenance() {
                    Observed::pending("the entry is still marked")
                } else {
                    Observed::Met(())
                }
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));
        assert_eq!(ops.maintenances.load(Ordering::SeqCst), 0);
        drop(host);
    }
}

/// **Maintenance legs respect the turn budget plus one unit and the one-unit
/// floor under a zero budget.**
#[test]
fn maintenance_legs_respect_turn_budget_and_one_unit_floor() {
    // Budgeted leg stops at the first unit boundary past the budget.
    {
        let ops = Arc::new(FakeOps::default());
        ops.maintenance_units_owed.store(1_000, Ordering::SeqCst);
        *ops.maintenance_unit_cost.lock().unwrap() = Duration::from_millis(10);
        let budget = Duration::from_millis(30);
        let (host, name, lease) = a_ready_vault_under(&ops, budget);
        arrange_for(&ops.maintenance_due_at, &name);
        host.wake_background();
        wait_for_maintenances(&ops, 1);
        wait_for_no_claim(&host, &name);
        let reading = host.maintenance_reading();
        assert_eq!(reading.legs, 1, "{reading:?}");
        assert!(
            (2..=4).contains(&reading.most_units_in_a_leg),
            "the leg ran {} units under a 30 ms budget of 10 ms units",
            reading.most_units_in_a_leg
        );
        let longest_unit = *ops.longest_maintenance_unit.lock().unwrap();
        assert!(
            reading.longest_leg >= budget,
            "the leg ended at {:?}, short of its {budget:?} budget",
            reading.longest_leg
        );
        assert!(
            reading.longest_leg < budget + longest_unit + Duration::from_millis(5),
            "the leg took {:?}, past its {budget:?} budget plus one unit of {longest_unit:?}",
            reading.longest_leg
        );
        drop((lease, host));
    }

    // Zero budget runs exactly one unit per leg.
    {
        let ops = Arc::new(FakeOps::default());
        ops.maintenance_units_owed.store(1_000, Ordering::SeqCst);
        let (host, name, lease) = a_ready_vault_under(&ops, Duration::ZERO);
        for leg in 1..=3 {
            arrange_for(&ops.maintenance_due_at, &name);
            host.wake_background();
            wait_for_maintenances(&ops, leg);
            wait_for_no_claim(&host, &name);
        }
        let reading = host.maintenance_reading();
        assert_eq!((reading.legs, reading.units), (3, 3), "{reading:?}");
        drop((lease, host));
    }
}

/// A resolved plan of no transitions for `name`, which the fake applies as it
/// stands.
fn an_empty_plan(name: &VaultName) -> norn_wire::ResolvedPlan {
    norn_wire::ResolvedPlan::new(
        norn_wire::VaultAddress::name(name.clone()),
        norn_wire::RootIdentity::from_device_and_inode(1, 1),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    )
}

/// **Unwinds in dispatch or in a whole scheduler ask never stall other vaults
/// in the same turn or later turns.**
#[test]
fn scheduler_and_dispatch_unwinds_isolate_failures_to_their_vault_or_turn() {
    // Dispatch unwind poisons alpha's gate; beta is still scheduled on a later wake.
    {
        let ops = Arc::new(FakeOps::default());
        let alpha = VaultName::new("alpha").unwrap();
        let beta = VaultName::new("beta").unwrap();
        let host = Host::new(
            Roots::Absent(&[&alpha, &beta]).registry(),
            Arc::clone(&ops),
            no_ambient_poll_policy(2),
        )
        .unwrap();
        let leases = (host.demand(&alpha).unwrap(), host.demand(&beta).unwrap());
        for name in [&alpha, &beta] {
            wait_for_state(&host, name, TrustState::Ready);
            wait_for_a_quiet_entry(&host, name);
        }

        let entry = host.shared.entries.get(&alpha).unwrap();
        let gate = Arc::clone(&entry);
        *ops.when_maintenance_owed_is_read.lock().unwrap() = Some((
            alpha.clone(),
            Box::new(move || {
                gate.gate
                    .run_under_the_next_hold(|_| panic!("a write left for the next hold unwinds"));
            }),
        ));
        arrange_for(&ops.maintenance_due_at, &alpha);
        host.wake_background();
        wait_until(
            "the scheduler's dispatch to unwind under alpha's gate",
            lifecycle_wait_budget(),
            || {
                if entry.gate.is_poisoned() {
                    Observed::Met(())
                } else {
                    Observed::pending("alpha's gate is not poisoned")
                }
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));
        assert_eq!(ops.maintenances.load(Ordering::SeqCst), 0);

        arrange_for(&ops.maintenance_due_at, &beta);
        host.wake_background();
        wait_for_maintenances(&ops, 1);

        entry.gate.clear_poison();
        drop((leases, host));
    }

    // Dispatch unwind on alpha still asks beta in the same turn.
    {
        let ops = Arc::new(FakeOps::default());
        let alpha = VaultName::new("alpha").unwrap();
        let beta = VaultName::new("beta").unwrap();
        let host = Host::new(
            Roots::Absent(&[&alpha, &beta]).registry(),
            Arc::clone(&ops),
            no_ambient_poll_policy(2),
        )
        .unwrap();
        let leases = (host.demand(&alpha).unwrap(), host.demand(&beta).unwrap());
        for name in [&alpha, &beta] {
            wait_for_state(&host, name, TrustState::Ready);
            wait_for_a_quiet_entry(&host, name);
        }

        let entry = host.shared.entries.get(&alpha).unwrap();
        let gate = Arc::clone(&entry);
        *ops.when_maintenance_owed_is_read.lock().unwrap() = Some((
            alpha.clone(),
            Box::new(move || {
                gate.gate
                    .run_under_the_next_hold(|_| panic!("a write left for the next hold unwinds"));
            }),
        ));
        *ops.maintenance_clock.lock().unwrap() = Some(Instant::now());
        host.wake_background();
        wait_for_maintenances(&ops, 1);
        assert!(
            entry.gate.is_poisoned(),
            "alpha's dispatch did not unwind, so the case did not test what it names"
        );

        entry.gate.clear_poison();
        drop((leases, host));
    }

    // A scheduler turn that unwinds whole still serves later wakes.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        host.shared
            .panic_in_scheduler_ask
            .store(true, Ordering::SeqCst);
        host.wake_background();
        wait_until("the armed ask to unwind", lifecycle_wait_budget(), || {
            if host.shared.panic_in_scheduler_ask.load(Ordering::SeqCst) {
                Observed::pending("the armed ask has not run")
            } else {
                Observed::Met(())
            }
        })
        .unwrap_or_else(|failure| panic!("{failure}"));
        owe_maintenance(&host, &ops, &name);
        wait_for_maintenances(&ops, 1);
        drop((lease, host));
    }
}

/// Whether the entry is marked, whether anything holds its claim, and how
/// many maintenance legs the fake has run, read under one hold.
fn mark_claim_and_legs(
    host: &Host<Arc<FakeOps>>,
    ops: &FakeOps,
    name: &VaultName,
) -> (bool, bool, usize) {
    let entry = host.shared.entries.get(name).unwrap();
    let state = entry.gate.lock().unwrap();
    (
        state.claim.owes_maintenance(),
        state.claim.is_held(),
        ops.maintenances.load(Ordering::SeqCst),
    )
}

/// **Blocking entry states (stale marker, owed heal rung, due teardown) mark
/// the entry instead of scheduling maintenance, and releasing the blocker
/// resumes maintenance.**
#[test]
fn blocking_states_mark_entry_instead_of_scheduling_maintenance() {
    // Stale arrival dropping its marker wakes the scheduler for a marked entry.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        wait_for_no_claim(&host, &name);
        let entry = host.shared.entries.get(&name).unwrap();
        let stale = {
            let mut state = entry.gate.lock().unwrap();
            let stale = state.claim.epoch();
            state.claim.mark(Job::Reconcile(name.clone(), stale));
            state.claim.supersede();
            stale
        };
        owe_maintenance(&host, &ops, &name);
        wait_for_the_mark(&host, &name);
        assert_eq!(ops.maintenances.load(Ordering::SeqCst), 0);

        run_job(&host.shared, Job::Reconcile(name.clone(), stale));
        wait_for_maintenances(&ops, 1);
        drop((lease, host));
    }

    // An entry owing a heal rung is marked and runs maintenance once recovery completes.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        *ops.terminal_poll.lock().unwrap() = Some(WatchError::Backend("lost".into()));
        poll_watchers(&host.shared);
        wait_for_state(&host, &name, backend_lost());
        wait_for_no_claim(&host, &name);
        {
            let entry = host.shared.entries.get(&name).unwrap();
            let state = entry.gate.lock().unwrap();
            assert!(state.owes_a_rung() && state.coverage.in_hand());
        }

        arrange_for(&ops.block_maintenance_at, &name);
        owe_maintenance(&host, &ops, &name);
        wait_for_the_mark(&host, &name);
        assert_eq!(
            mark_claim_and_legs(&host, &ops, &name),
            (true, false, 0),
            "a maintenance leg was scheduled over an entry owing a rung"
        );

        *ops.block_maintenance_at.lock().unwrap() = None;
        let recovering = host.demand(&name).unwrap();
        wait_for_maintenances(&ops, 1);
        drop((recovering, lease, host));
    }

    // An entry with teardown due is only marked, never scheduled.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        drop(lease);
        wait_for_no_claim(&host, &name);
        {
            let entry = host.shared.entries.get(&name).unwrap();
            let mut state = entry.gate.lock().unwrap();
            state.detach_due = true;
            assert!(state.coverage.in_hand() && !state.claim.is_held());
        }

        arrange_for(&ops.block_maintenance_at, &name);
        owe_maintenance(&host, &ops, &name);
        wait_for_the_mark(&host, &name);
        assert_eq!(
            mark_claim_and_legs(&host, &ops, &name),
            (true, false, 0),
            "a maintenance leg was scheduled over an entry whose teardown is due"
        );
        *ops.block_maintenance_at.lock().unwrap() = None;
        drop(host);
    }
}

/// **Returning stance from refuse to serve and committing an engine delivery
/// each wake the scheduler on their own.**
#[test]
fn stance_return_and_engine_delivery_commit_each_wake_the_scheduler() {
    // Stance transition from Refuse back to Serve wakes the scheduler.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        wait_for_no_claim(&host, &name);
        let entry = host.shared.entries.get(&name).unwrap();
        {
            let mut state = entry.gate.lock().unwrap();
            state.withdraw_trust(UntrustedReason::environmental_refusal("refused"));
            assert_eq!(state.read_stance(), ReadStance::Refuse);
        }

        arrange_for(&ops.maintenance_due_at, &name);
        let stance_wakes = entry.gate.lock().unwrap().stance_wakes;
        entry.gate.lock().unwrap().trust = TrustState::Ready;
        assert_eq!(
            entry.gate.lock().unwrap().stance_wakes,
            stance_wakes + 1,
            "the return to serve sent no wake"
        );
        wait_for_maintenances(&ops, 1);
        drop((lease, host));
    }

    // Committing an engine delivery wakes the scheduler.
    {
        use crate::reload::EngineConfigReceiver;
        use crate::semantic::SemanticEngines;

        let scratch = std::env::temp_dir().join("norn-host-delivery-wake");
        let engines = SemanticEngines::new(
            norn_config::ConfigDirs::new(scratch.join("config"), scratch.join("data")).unwrap(),
        );
        let ops = Arc::new(FakeOps {
            semantic: Some(Arc::clone(&engines)),
            ..FakeOps::default()
        });
        let (host, name, lease) = a_ready_vault(&ops);
        engines.receive(&name, None);

        arrange_for(&ops.maintenance_due_at, &name);
        {
            let entry = host.shared.entries.get(&name).unwrap();
            let mut state = entry.gate.lock().unwrap();
            let wakes = host.scheduler_reading().wakes;
            let leg = state.claim.epoch();
            let coverage = state.coverage.take(leg).expect("the coverage is parked");
            record_active_declaration(&mut state, &*host.shared.ops, &name, &coverage);
            state.coverage.park_by(leg, coverage);
            assert!(
                state.delivered_engine.is_some(),
                "no delivery was committed"
            );
            assert_eq!(
                host.scheduler_reading().wakes,
                wakes + 1,
                "the delivery's commit sent no wake"
            );
        }
        wait_for_maintenances(&ops, 1);
        drop((lease, host));
    }
}

/// **A clock a leg brings earlier while it holds the coverage is read at the
/// leg's release.** A reconcile turn brings the maintenance clock in from
/// none to a moment ahead and announces it with a wake, as a production leg
/// that records a death announces the death prune's deadline. The ask that
/// wake starts runs while the turn still holds the coverage, so it reads the
/// entry's reading from before the turn; the turn's release must wake the
/// scheduler again, whose ask reads the clock off the returned coverage, and
/// the maintenance starts at that deadline with no other wake.
#[test]
fn a_clock_a_leg_brings_earlier_while_it_holds_the_coverage_is_read_at_its_release() {
    let ops = Arc::new(FakeOps::default());
    let (host, _name, lease) = a_ready_vault(&ops);
    // Each maintenance leg restarts the clock an hour on, so one leg runs.
    *ops.maintenance_period.lock().unwrap() = Some(Duration::from_secs(3600));
    let due = Instant::now() + Duration::from_secs(1);
    *ops.clock_on_next_reconcile.lock().unwrap() = Some(due);
    ops.block_reconcile.store(true, Ordering::SeqCst);
    ops.facts_on_next_polls.store(1, Ordering::SeqCst);
    poll_watchers(&host.shared);
    wait_for_flag("reconcile_started", &ops.reconcile_started);
    let scheduler = &host.shared.scheduler;
    wait_until(
        "the turn's wake to be answered",
        lifecycle_wait_budget(),
        || {
            if scheduler.has_answered_every_wake() {
                Observed::Met(())
            } else {
                Observed::pending("the scheduler has a wake to answer")
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
    let deadlines = host.scheduler_reading().deadlines;

    ops.block_reconcile.store(false, Ordering::SeqCst);
    ops.reconcile_release.store(true, Ordering::SeqCst);
    assert!(
        Instant::now() < due,
        "the turn was released past the clock, so its own end could start the maintenance"
    );
    wait_for_maintenances(&ops, 1);
    assert!(
        host.scheduler_reading().deadlines > deadlines,
        "the maintenance started without the clock's deadline being reached"
    );
    drop((lease, host));
}
