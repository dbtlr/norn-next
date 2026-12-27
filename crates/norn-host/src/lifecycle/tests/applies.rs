//! The apply seam's lifecycle cases: how an apply is admitted onto its
//! entry, when the head of the queue takes the claim, what it takes in, and
//! how its caller is answered.
//!
//! Each case is one of the seam's named lifecycle cases, run against the
//! fake ops: the apply job's own work — planning, the applier, the changeset
//! — is the ops', and what is pinned here is the choreography around it. A
//! case whose claim is about the store the choreography leaves runs the
//! production ops under a thin wrapper instead. The
//! hosts here run no ambient dispatcher tick inside a case, so anything that
//! ran did so without one.

use super::*;
use norn_wire::{
    ApplyReport, ChangesetOutcome, ReasonCode, ResolvedPlan, RootIdentity, VaultAddress,
};

/// A resolved plan of no transitions for `name`: the fake applies it as it
/// stands.
fn a_plan(name: &VaultName) -> norn_wire::PlanDocument {
    norn_wire::PlanDocument::resolved(ResolvedPlan::new(
        VaultAddress::name(name.clone()),
        RootIdentity::from_device_and_inode(1, 1),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    ))
}

/// The resolved plan inside [`a_plan`].
fn the_plan(name: &VaultName) -> ResolvedPlan {
    match a_plan(name) {
        norn_wire::PlanDocument::Resolved(plan) => plan,
        norn_wire::PlanDocument::Operations(_) => unreachable!("a_plan is resolved"),
    }
}

/// A host over one vault with no ambient tick, holding the vault `Ready` and
/// quiet: the attach's leg has ended and the scheduler has answered its wakes.
fn a_ready_vault(ops: &Arc<FakeOps>) -> (Host<Arc<FakeOps>>, VaultName, DemandLease<Arc<FakeOps>>) {
    let name = VaultName::new("notes").unwrap();
    let host = host_without_ambient_polling(Arc::clone(ops), Roots::Absent(&[&name]), 1);
    let lease = host.demand(&name).unwrap();
    wait_for_state(&host, &name, TrustState::Ready);
    wait_for_a_quiet_entry(&host, &name);
    (host, name, lease)
}

/// The applies the fake ran, read once one has.
fn wait_for_an_apply(ops: &FakeOps) -> AppliedWhen {
    wait_until("the apply to run", lifecycle_wait_budget(), || {
        match ops.applies_ran.lock().unwrap().first() {
            Some(when) => Observed::Met(*when),
            None => Observed::pending("no apply ran"),
        }
    })
    .unwrap_or_else(|failure| panic!("{failure}"))
}

/// The report an answer that applied carries.
fn applied(answer: ApplyAnswer) -> ApplyReport {
    answer.expect("the apply applied").report
}

/// Wait until the fake has run `expected` reconciles, counting one that is
/// blocked inside the fake.
fn wait_for_reconciles_begun(ops: &FakeOps, expected: usize) {
    wait_until("the reconciles to begin", lifecycle_wait_budget(), || {
        let begun = ops.reconciles.load(Ordering::SeqCst);
        if begun >= expected {
            Observed::Met(())
        } else {
            Observed::pending(format!("{begun} reconciles begun"))
        }
    })
    .unwrap_or_else(|failure| panic!("{failure}"));
}

/// Start a reconcile turn over the ready vault `name` and hold it inside the
/// fake: a watcher poll delivers one fact and schedules the turn.
fn hold_a_reconcile_turn(ops: &FakeOps, host: &Host<Arc<FakeOps>>) {
    ops.block_reconcile.store(true, Ordering::SeqCst);
    ops.facts_on_next_polls.store(1, Ordering::SeqCst);
    poll_watchers(&host.shared);
    wait_for_flag("reconcile_started", &ops.reconcile_started);
}

/// The answer `pending` gives, waited for within the lifecycle budget, so a
/// queued apply nothing answers fails the case rather than hanging it.
fn answer_of(pending: PendingApply) -> ApplyAnswer {
    let (sent, answer) = mpsc::channel();
    thread::spawn(move || {
        let _ = sent.send(pending.wait());
    });
    wait_until(
        "the apply to be answered",
        lifecycle_wait_budget(),
        || match answer.try_recv() {
            Ok(answered) => Observed::Met(answered),
            Err(_) => Observed::pending("the apply is still waiting"),
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"))
}

/// The cause an apply answered not applied carries, where it stopped before
/// planning: no plan beside it.
fn not_applied_cause(answer: ApplyAnswer) -> ErrorEnvelope {
    let refused = answer.expect_err("the apply answered as applied");
    match refused.detail() {
        ErrorDetail::ApplyNotRun {
            cause, plan: None, ..
        } => cause.clone(),
        other => panic!("the apply answered {other:?}"),
    }
}

/// Begin the idle detach of `name`, whose lease has gone, and hold it inside
/// the fake's detach: the release window stands open over the entry.
fn hold_an_idle_detach(ops: &FakeOps, host: &Host<Arc<FakeOps>>, name: &VaultName) {
    ops.block_detach.store(true, Ordering::SeqCst);
    dispatcher_tick(&host.shared, Instant::now() + Duration::from_secs(61));
    wait_for_flag("detach_started", &ops.detach_started);
    assert!(
        host.shared
            .entries
            .get(name)
            .unwrap()
            .gate
            .lock()
            .unwrap()
            .detach_in_flight,
        "no idle detach stands open over the entry"
    );
}

/// Hold reconcile `turn` inside the fake, and answer whether the apply
/// queued on `name` is still queued while it runs — that turn is not the
/// apply's own intake — then let it go.
fn the_turn_runs_ahead_of_the_queue(
    ops: &FakeOps,
    host: &Host<Arc<FakeOps>>,
    name: &VaultName,
    turn: usize,
) {
    wait_for_reconciles_begun(ops, turn);
    wait_for_flag("reconcile_started", &ops.reconcile_started);
    {
        let entry = host.shared.entries.get(name).unwrap();
        let state = entry.gate.lock().unwrap();
        assert!(
            !state.applies.is_empty() && state.running_apply.is_none(),
            "the apply took the claim at the turn its entry owed before trust was held"
        );
    }
    ops.reconcile_release.store(true, Ordering::SeqCst);
}

/// What [`an_apply_handed_off_into_a_full_queue`] leaves a case: the host,
/// the vault the apply was admitted against, the apply's handle and the two
/// vaults' leases.
type HandedOff = (
    Host<Arc<FakeOps>>,
    VaultName,
    PendingApply,
    [DemandLease<Arc<FakeOps>>; 2],
);

/// Two ready vaults on one worker, `a` and `b`, with an apply queued on
/// `a` behind a reconcile turn and `b`'s reconcile filling the job queue
/// when that turn ends: the turn's hand-off meets a full queue, and so does
/// the send its leg's end tries again. Answers the host, the two names, the
/// apply's handle and the leases.
fn an_apply_handed_off_into_a_full_queue(ops: &Arc<FakeOps>, maintenance_due: bool) -> HandedOff {
    let a = VaultName::new("a").unwrap();
    let b = VaultName::new("b").unwrap();
    let host = host_without_ambient_polling(Arc::clone(ops), Roots::Absent(&[&a, &b]), 1);
    let leases = [&a, &b].map(|name| {
        let lease = host.demand(name).unwrap();
        wait_for_state(&host, name, TrustState::Ready);
        lease
    });
    hold_a_reconcile_turn(ops, &host);
    if maintenance_due {
        arrange_for(&ops.maintenance_due_at, &a);
    }
    let pending = host
        .admit_apply(&a, norn_wire::Verb::Apply, a_plan(&a))
        .expect("admitted");
    ops.block_reconcile.store(false, Ordering::SeqCst);
    ops.facts_on_next_polls.store(1, Ordering::SeqCst);
    poll_watchers(&host.shared);
    assert!(
        host.shared
            .entries
            .get(&b)
            .unwrap()
            .gate
            .lock()
            .unwrap()
            .claim
            .slot_taken(),
        "b's reconcile is not waiting in the queue"
    );

    ops.reconcile_release.store(true, Ordering::SeqCst);
    let entry = host.shared.entries.get(&a).unwrap();
    wait_until(
        "a's hand-off to stand on its marker once b's reconcile ran",
        lifecycle_wait_budget(),
        || {
            let state = entry.gate.lock().unwrap();
            if ops.reconciles.load(Ordering::SeqCst) == 2
                && state.claim.marker().is_some()
                && !state.claim.slot_taken()
            {
                Observed::Met(())
            } else {
                Observed::pending("a's hand-off is not yet on its marker")
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
    (host, a, pending, leases)
}

/// Whether `host` refuses the registration changes an apply holds off, and
/// an explicit reload, over `name`: `vault unregister` and `vault set` as
/// held, and the reload as unavailable.
fn registration_changes_refuse_as_held(host: &Host<Arc<FakeOps>>, name: &VaultName) {
    assert_eq!(
        host.unregister(&RegistrationTarget::Name(name.clone()), false),
        Err(RegistrationRefusal::Held(HeldBy::Request)),
        "vault unregister was not refused as held"
    );
    assert_eq!(
        host.amend_registration(&VaultSetParams::new(name.clone()))
            .map(|_| ()),
        Err(RegistrationRefusal::Held(HeldBy::Request)),
        "vault set was not refused as held"
    );
}

/// A ready vault over a root on disk, which a park can be raised over.
#[cfg(unix)]
fn a_ready_vault_on_disk(
    ops: &Arc<FakeOps>,
    scratch: &Scratch,
) -> (
    Host<Arc<FakeOps>>,
    VaultName,
    std::path::PathBuf,
    DemandLease<Arc<FakeOps>>,
) {
    let name = VaultName::new("notes").unwrap();
    let root = scratch.root().join("notes");
    let host = host_without_ambient_polling(
        Arc::clone(ops),
        Roots::Created(&[(&name, root.as_path())]),
        1,
    );
    let lease = host.demand(&name).unwrap();
    wait_for_state(&host, &name, TrustState::Ready);
    (host, name, root, lease)
}

/// The cause a serving layer abandons an apply with: the host is stopping.
fn stopping() -> ErrorEnvelope {
    ErrorEnvelope::new("the host is stopping", ErrorDetail::draining())
}

/// **Admission over a free claim takes it immediately, and a queued apply
/// suppresses quiet maintenance work.**
#[test]
fn admission_takes_free_claim_and_prevents_quiet_maintenance() {
    // Admission over a free claim takes the claim before admit_apply returns.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let entry = host.shared.entries.get(&name).unwrap();
        assert!(
            !entry.gate.lock().unwrap().claim.is_held(),
            "something held the claim before the apply arrived"
        );
        ops.block_apply.store(true, Ordering::SeqCst);

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        assert!(
            entry.gate.lock().unwrap().claim.is_held(),
            "the apply was admitted over a free claim and did not take it"
        );
        wait_for_flag("apply_started", &ops.apply_started);
        ops.apply_release.store(true, Ordering::SeqCst);

        match applied(pending.wait()) {
            ApplyReport::Applied {
                plan, changeset, ..
            } => {
                assert_eq!(plan, the_plan(&name));
                assert_eq!(changeset, ChangesetOutcome::Committed);
            }
            other => panic!("the apply answered {other:?}"),
        }
        drop((lease, host));
    }

    // A queued apply prevents quiet maintenance work.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        arrange_for(&ops.block_maintenance_at, &name);
        owe_maintenance(&host, &ops, &name);
        poll_watchers(&host.shared);
        wait_for_flag("maintenance_started", &ops.maintenance_started);
        let entry = host.shared.entries.get(&name).unwrap();
        let epoch = entry.gate.lock().unwrap().claim.epoch();
        let progress = reporter(&entry, epoch);
        assert!(progress.quiet_maintenance_allowed());
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        let allowed_with_apply_waiting = progress.quiet_maintenance_allowed();
        ops.maintenance_release.store(true, Ordering::SeqCst);
        applied(pending.wait());
        assert!(
            !allowed_with_apply_waiting,
            "quiet work overtook a queued apply"
        );
        drop((lease, host));
    }
}

/// **Queued applies take the claim ahead of follow-on reconcile turns, due
/// maintenance scans, and sustained edit streams.**
#[test]
fn apply_preempts_next_reconcile_turn_maintenance_and_sustained_edit_streams() {
    // Arriving during a reconcile takes the claim before the next turn and maintenance.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let entry = host.shared.entries.get(&name).unwrap();
        hold_a_reconcile_turn(&ops, &host);
        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        owe_maintenance(&host, &ops, &name);

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("an apply over an entry taking in a change is admitted");
        {
            let state = entry.gate.lock().unwrap();
            assert!(!state.applies.is_empty(), "the apply was not queued");
            assert!(
                state.claim.leg().is_some(),
                "the turn no longer held the claim when admission returned"
            );
        }

        ops.hold_reconciles_from.store(2, Ordering::SeqCst);
        ops.block_reconcile.store(false, Ordering::SeqCst);
        ops.reconcile_release.store(true, Ordering::SeqCst);
        wait_for_reconciles_begun(&ops, 2);
        {
            let state = entry.gate.lock().unwrap();
            assert!(
                state.applies.is_empty() && state.running_apply.is_some(),
                "the reconcile after the turn is not the apply's intake"
            );
        }
        assert_eq!(ops.maintenances.load(Ordering::SeqCst), 0);
        ops.later_reconcile_release.store(true, Ordering::SeqCst);

        applied(pending.wait());
        assert_eq!(
            ops.applies_ran.lock().unwrap().first().copied(),
            Some(AppliedWhen {
                reconciles: 2,
                maintenances: 0,
                reader_stood: true,
            }),
            "the apply ran after another turn or a maintenance scan"
        );
        drop((lease, host));
    }

    // Under a sustained edit stream, a queued apply runs within one turn.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        arrange_for(&ops.continuous_fact_handoff_for, &name);
        ops.hold_reconciles_from.store(3, Ordering::SeqCst);
        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        poll_watchers(&host.shared);
        wait_for_reconciles_begun(&ops, 3);

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("an apply over an entry taking in a stream is admitted");
        ops.later_reconcile_release.store(true, Ordering::SeqCst);
        let when = wait_for_an_apply(&ops);
        *ops.continuous_fact_handoff_for.lock().unwrap() = None;

        assert_eq!(
            when.reconciles, 4,
            "the apply waited more than the turn in flight and its own intake"
        );
        applied(pending.wait());
        drop((lease, host));
    }

    // A maintenance scan coming due during a poll yields to an apply queued behind the poll.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        *ops.poll_gate.lock().unwrap() = Some(name.clone());
        let shared = Arc::clone(&host.shared);
        let polling = thread::spawn(move || poll_watchers(&shared));
        wait_for_flag("poll_started", &ops.poll_started);
        owe_maintenance(&host, &ops, &name);

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        assert!(
            !host
                .shared
                .entries
                .get(&name)
                .unwrap()
                .gate
                .lock()
                .unwrap()
                .applies
                .is_empty(),
            "the apply did not queue behind the poll"
        );
        *ops.poll_gate.lock().unwrap() = None;
        ops.poll_release.store(true, Ordering::SeqCst);
        polling.join().expect("the poll");
        applied(answer_of(pending));
        assert_eq!(
            ops.applies_ran.lock().unwrap()[0].maintenances,
            0,
            "a maintenance scan ran ahead of the apply queued before it began"
        );
        wait_for_maintenance(&ops);
        drop((lease, host));
    }
}

/// **Apply intake publishes healing while deriving prior facts, restores `Ready`
/// for the apply, and holds back facts delivered during the apply for a
/// follow-on reconcile.**
#[test]
fn apply_intake_publishes_healing_and_respects_fact_cutoff() {
    // Intake publishes healing while deriving and Ready once finished.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.block_reconcile.store(true, Ordering::SeqCst);
        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        ops.block_apply.store(true, Ordering::SeqCst);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        wait_for_flag("reconcile_started", &ops.reconcile_started);

        assert!(
            matches!(
                host.state_without_run(&name),
                Ok(TrustState::Warming {
                    phase: WarmingPhase::Healing,
                    ..
                })
            ),
            "the intake derived under {:?}",
            host.state_without_run(&name)
        );
        ops.reconcile_release.store(true, Ordering::SeqCst);
        wait_for_flag("apply_started", &ops.apply_started);
        assert_eq!(host.state_without_run(&name), answered(TrustState::Ready));
        ops.apply_release.store(true, Ordering::SeqCst);
        applied(answer_of(pending));
        drop((lease, host));
    }

    // Intake cutoff: facts delivered during apply wait for changeset, then reconcile.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        ops.block_apply.store(true, Ordering::SeqCst);

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        wait_for_flag("apply_started", &ops.apply_started);
        assert_eq!(
            ops.applies_ran
                .lock()
                .unwrap()
                .first()
                .map(|when| when.reconciles),
            Some(1),
            "the apply did not derive the fact delivered before it first"
        );
        assert_eq!(*ops.reconciled_batches.lock().unwrap(), vec![a_fact()]);

        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        poll_watchers(&host.shared);
        assert_eq!(
            ops.facts_on_next_polls.load(Ordering::SeqCst),
            1,
            "a fact delivered during the apply was taken in before its changeset"
        );
        let hold = host
            .begin_read(&name)
            .expect("a read during an apply answers at once");
        assert_eq!(
            hold.reading().published(),
            &Demand::State(TrustState::Ready),
            "a read during the apply did not answer the state before it"
        );
        drop(hold);

        ops.apply_release.store(true, Ordering::SeqCst);
        applied(pending.wait());
        wait_for_reconciles_begun(&ops, 2);
        wait_for_state(&host, &name, TrustState::Ready);
        assert_eq!(
            *ops.reconciled_batches.lock().unwrap(),
            vec![a_fact(), a_fact()],
            "the fact that waited through the apply was not derived after it"
        );
        drop((lease, host));
    }
}

/// **An apply unwinding before publication answers `NotRun` (even when awaited
/// after re-attach), while an unwind after the publishing mark answers
/// `OutcomeUnknown` with the resolved plan.**
#[test]
fn apply_unwinds_before_and_after_publishing_mark_and_late_wait() {
    // Unwind before publishing mark.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.panic_in_apply_before_publishing
            .store(true, Ordering::SeqCst);

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        let refused = pending
            .wait()
            .expect_err("an unwound apply answered applied");

        assert_eq!(refused.code(), &ReasonCode::HostApplyNotRun);
        let expected_cause =
            ReadRefusal::NotServing(Demand::State(unwound(APPLY_PANIC))).answer(&name);
        assert_eq!(
            refused.detail(),
            &ErrorDetail::apply_not_run(expected_cause, Some(the_plan(&name)))
        );
        drop((lease, host));
    }

    // Late wait after re-attach still gets the unwind cause published at failure.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.panic_in_apply_before_publishing
            .store(true, Ordering::SeqCst);

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        wait_for_state(&host, &name, unwound(APPLY_PANIC));
        ops.panic_in_apply_before_publishing
            .store(false, Ordering::SeqCst);
        let again = host.demand(&name).unwrap();
        wait_for_state(&host, &name, TrustState::Ready);

        let refused = answer_of(pending).expect_err("an unwound apply answered applied");
        let expected_cause =
            ReadRefusal::NotServing(Demand::State(unwound(APPLY_PANIC))).answer(&name);
        assert_eq!(
            refused.detail(),
            &ErrorDetail::apply_not_run(expected_cause, Some(the_plan(&name)))
        );
        drop((again, lease, host));
    }

    // Unwind after publishing mark answers outcome unknown with the resolved plan.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.panic_in_apply_after_publishing
            .store(true, Ordering::SeqCst);

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        let unknown = pending
            .wait()
            .expect_err("an unwound apply answered applied");

        assert_eq!(unknown.code(), &ReasonCode::HostApplyOutcomeUnknown);
        assert_eq!(
            unknown.detail(),
            &ErrorDetail::apply_outcome_unknown(the_plan(&name))
        );
        drop((lease, host));
    }
}

/// **A failed changeset answers `Healing` and schedules reconciliation, and
/// dropping a `PendingApply` lets the apply finish and release its claim.**
#[test]
fn apply_changeset_healing_and_dropped_handle_completion() {
    // Changeset that cannot commit answers Applied { Healing } and heals.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.heal_in_apply.store(true, Ordering::SeqCst);

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        match applied(pending.wait()) {
            ApplyReport::Applied {
                plan, changeset, ..
            } => {
                assert_eq!(plan, the_plan(&name));
                assert_eq!(changeset, ChangesetOutcome::Healing);
            }
            other => panic!("the apply answered {other:?}"),
        }
        wait_for_reconciles_begun(&ops, 1);
        wait_for_state(&host, &name, TrustState::Ready);
        assert_eq!(
            *ops.reconciled_batches.lock().unwrap(),
            vec![a_fact()],
            "the heal the changeset owes was not derived"
        );
        drop((lease, host));
    }

    // Dropped PendingApply does not stop the apply; subsequent apply runs normally.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let entry = host.shared.entries.get(&name).unwrap();
        ops.block_apply.store(true, Ordering::SeqCst);

        drop(
            host.admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
                .expect("admitted"),
        );
        wait_for_flag("apply_started", &ops.apply_started);
        ops.apply_release.store(true, Ordering::SeqCst);
        wait_until(
            "the apply nobody waits for to give the claim back",
            lifecycle_wait_budget(),
            || {
                let held = entry.gate.lock().unwrap().claim.is_held();
                if held {
                    Observed::pending("the claim is held")
                } else {
                    Observed::Met(())
                }
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));
        assert_eq!(ops.applies_ran.lock().unwrap().len(), 1);

        ops.block_apply.store(false, Ordering::SeqCst);
        applied(
            host.admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
                .expect("admitted")
                .wait(),
        );
        assert_eq!(ops.applies_ran.lock().unwrap().len(), 2);
        drop((lease, host));
    }
}

/// **Applies admitted over a reconcile or idle detach queued in the channel
/// supersede them through the queue slot, and applies admitted during a
/// watcher poll take the claim when the poll ends.**
#[test]
fn apply_over_queued_channel_jobs_or_watcher_poll_handoff() {
    // Supersedes reconcile waiting in channel via queue slot.
    {
        let ops = Arc::new(FakeOps::default());
        let name = VaultName::new("a").unwrap();
        let holding = VaultName::new("b").unwrap();
        let host =
            host_without_ambient_polling(Arc::clone(&ops), Roots::Absent(&[&name, &holding]), 1);
        let lease = host.demand(&name).unwrap();
        wait_for_state(&host, &name, TrustState::Ready);
        ops.block_attach.store(true, Ordering::SeqCst);
        let holding_lease = host.demand(&holding).unwrap();
        wait_for_flag("attach_started", &ops.attach_started);

        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        poll_watchers(&host.shared);
        let entry = host.shared.entries.get(&name).unwrap();
        let reconcile = {
            let state = entry.gate.lock().unwrap();
            assert!(
                matches!(state.claim.marker(), Some(Job::Reconcile(..))),
                "the poll scheduled no reconcile"
            );
            state.claim.slot().expect("the reconcile is in the channel")
        };

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        {
            let state = entry.gate.lock().unwrap();
            assert!(
                matches!(state.claim.marker(), Some(Job::Apply(..))),
                "the apply did not take the claim over the reconcile"
            );
            assert_eq!(
                state.claim.slot(),
                Some(reconcile),
                "the apply was sent beside the reconcile already in the channel"
            );
        }

        ops.block_attach.store(false, Ordering::SeqCst);
        ops.attach_release.store(true, Ordering::SeqCst);
        let when = wait_for_an_apply(&ops);
        applied(pending.wait());
        assert_eq!(
            when.reconciles, 1,
            "the superseded reconcile ran, or the apply did not derive its fact"
        );
        drop((lease, holding_lease, host));
    }

    // Supersedes idle detach waiting in channel; detach does not run.
    {
        let ops = Arc::new(FakeOps::default());
        let name = VaultName::new("a").unwrap();
        let holding = VaultName::new("b").unwrap();
        let host =
            host_without_ambient_polling(Arc::clone(&ops), Roots::Absent(&[&name, &holding]), 1);
        drop(host.demand(&name).unwrap());
        wait_for_state(&host, &name, TrustState::Ready);
        ops.block_attach.store(true, Ordering::SeqCst);
        let holding_lease = host.demand(&holding).unwrap();
        wait_for_flag("attach_started", &ops.attach_started);
        dispatcher_tick(&host.shared, Instant::now() + Duration::from_secs(61));
        let entry = host.shared.entries.get(&name).unwrap();
        assert!(
            matches!(
                entry.gate.lock().unwrap().claim.marker(),
                Some(Job::Detach(..))
            ),
            "no idle detach waits in the channel"
        );

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        ops.block_attach.store(false, Ordering::SeqCst);
        ops.attach_release.store(true, Ordering::SeqCst);

        applied(answer_of(pending));
        assert_eq!(ops.detaches.load(Ordering::SeqCst), 0, "the detach ran");
        drop((holding_lease, host));
    }

    // Admitted during a watcher poll takes the claim when the poll ends.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        *ops.poll_gate.lock().unwrap() = Some(name.clone());
        let polling = Arc::clone(&host.shared);
        let poll = thread::spawn(move || poll_watchers(&polling));
        wait_for_flag("poll_started", &ops.poll_started);

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        assert!(
            !host
                .shared
                .entries
                .get(&name)
                .unwrap()
                .gate
                .lock()
                .unwrap()
                .applies
                .is_empty(),
            "the apply did not queue behind the poll"
        );
        *ops.poll_gate.lock().unwrap() = None;
        ops.poll_release.store(true, Ordering::SeqCst);
        poll.join().unwrap();

        applied(answer_of(pending));
        drop((lease, host));
    }
}

/// **Queued applies are answered not-applied with the exact published cause
/// when the preceding leg unwinds, loses trust, or fails to attach.**
#[test]
fn queued_applies_answered_not_applied_on_unwind_lost_trust_or_failed_attach() {
    // Leg unwind answers every queued apply with the unwind.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.panic_in_reconcile.store(true, Ordering::SeqCst);
        hold_a_reconcile_turn(&ops, &host);
        let first = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        let second = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");

        ops.reconcile_release.store(true, Ordering::SeqCst);
        let expected =
            ReadRefusal::NotServing(Demand::State(unwound(RECONCILE_PANIC))).answer(&name);
        assert_eq!(not_applied_cause(answer_of(first)), expected);
        assert_eq!(not_applied_cause(answer_of(second)), expected);
        assert!(ops.applies_ran.lock().unwrap().is_empty());
        drop((lease, host));
    }

    // Lost trust during reconcile answers queued apply with the loss.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.terminal_reconcile.store(true, Ordering::SeqCst);
        hold_a_reconcile_turn(&ops, &host);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");

        ops.reconcile_release.store(true, Ordering::SeqCst);
        let lost = TrustState::untrusted(watcher_lost(WatchError::Backend("lost".into())));
        assert_eq!(
            not_applied_cause(answer_of(pending)).runless(),
            ReadRefusal::NotServing(Demand::State(lost)).answer(&name)
        );
        assert!(ops.applies_ran.lock().unwrap().is_empty());
        drop((lease, host));
    }

    // Failed attach answers queued apply with the attach failure.
    {
        let ops = Arc::new(FakeOps::default());
        let name = VaultName::new("notes").unwrap();
        let host = host_without_ambient_polling(Arc::clone(&ops), Roots::Absent(&[&name]), 1);
        ops.block_attach.store(true, Ordering::SeqCst);
        ops.terminal_attach.store(true, Ordering::SeqCst);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("an apply over an unattached vault is admitted");
        wait_for_flag("attach_started", &ops.attach_started);
        assert!(
            !host
                .shared
                .entries
                .get(&name)
                .unwrap()
                .gate
                .lock()
                .unwrap()
                .applies
                .is_empty(),
            "the apply did not queue behind the attach"
        );

        ops.attach_release.store(true, Ordering::SeqCst);
        let lost = TrustState::untrusted(watcher_lost(WatchError::Backend("lost".into())));
        assert_eq!(
            not_applied_cause(answer_of(pending)).runless(),
            ReadRefusal::NotServing(Demand::State(lost)).answer(&name)
        );
        assert!(ops.applies_ran.lock().unwrap().is_empty());
        drop(host);
    }
}

/// **Case 10, a park: a park answers every queued apply not applied at
/// once, with the park.**
#[cfg(unix)]
#[test]
fn a_park_answers_every_queued_apply_not_applied_at_once_with_the_park() {
    for park in [Park::Identity, Park::DuplicateRoot] {
        let scratch = temp_base("apply-queued-over-a-park");
        let ops = Arc::new(FakeOps::default());
        let name = VaultName::new("notes").unwrap();
        let root = scratch.root().join("notes");
        let host = host_without_ambient_polling(
            Arc::clone(&ops),
            Roots::Created(&[(&name, root.as_path())]),
            1,
        );
        let lease = host.demand(&name).unwrap();
        wait_for_state(&host, &name, TrustState::Ready);
        hold_a_reconcile_turn(&ops, &host);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");

        let refused = park_entry(&host, &name, &root, park);
        let cause = not_applied_cause(answer_of(pending));
        assert_eq!(cause.detail(), &refused, "{park:?}");
        ops.reconcile_release.store(true, Ordering::SeqCst);
        assert!(ops.applies_ran.lock().unwrap().is_empty(), "{park:?}");
        drop((lease, host));
    }

    let ops = Arc::new(FakeOps::default());
    let name = VaultName::new("notes").unwrap();
    let host = host_without_ambient_polling(Arc::clone(&ops), Roots::Absent(&[&name]), 1);
    ops.block_attach.store(true, Ordering::SeqCst);
    ops.contend_attach.store(true, Ordering::SeqCst);
    let pending = host
        .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
        .expect("admitted");
    wait_for_flag("attach_started", &ops.attach_started);
    ops.attach_release.store(true, Ordering::SeqCst);
    let cause = not_applied_cause(answer_of(pending));
    assert_eq!(
        cause,
        ReadRefusal::NotServing(Demand::MaintainerContended(MaintainerIdentity::unknown()))
            .answer(&name),
        "a maintainer held elsewhere"
    );
    drop(host);
}

/// **Host destruction answers queued applies at once with `ReleasingCoverage`
/// whether queued behind a reconcile turn or an idle detach.**
#[test]
fn host_destruction_answers_queued_applies_at_once_behind_turn_or_detach() {
    // Behind a reconcile turn.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_reconcile_turn(&ops, &host);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");

        let destroyed = thread::spawn(move || drop(host));
        let cause = not_applied_cause(answer_of(pending));
        assert_eq!(
            cause.runless(),
            ReadRefusal::NotServing(Demand::State(TrustState::warming(
                WarmingPhase::ReleasingCoverage,
                0,
                None,
                0,
                None
            )))
            .answer(&name)
        );
        assert!(
            !destroyed.is_finished(),
            "the destruction did not wait for the turn"
        );
        ops.reconcile_release.store(true, Ordering::SeqCst);
        destroyed.join().expect("the host was destroyed");
        assert!(ops.applies_ran.lock().unwrap().is_empty());
        drop(lease);
    }

    // Behind an idle detach.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        drop(lease);
        hold_an_idle_detach(&ops, &host, &name);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");

        let destroyed = thread::spawn(move || drop(host));
        let cause = not_applied_cause(answer_of(pending));
        assert_eq!(
            cause.runless(),
            ReadRefusal::NotServing(Demand::State(TrustState::warming(
                WarmingPhase::ReleasingCoverage,
                0,
                None,
                0,
                None
            )))
            .answer(&name)
        );
        assert!(
            !destroyed.is_finished(),
            "the destruction did not wait for the detach"
        );
        ops.block_detach.store(false, Ordering::SeqCst);
        ops.detach_release.store(true, Ordering::SeqCst);
        destroyed.join().expect("the host was destroyed");
        assert!(ops.applies_ran.lock().unwrap().is_empty());
    }
}

/// **An idle detach in flight re-arms attach and runs the queued apply when
/// demand can re-arm, or answers queued applies `Unattached` when trust is
/// withheld.**
#[test]
fn idle_detach_in_flight_rearms_attach_or_answers_queue_when_unrearmed() {
    // Re-arms attach and runs the apply.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        drop(lease);
        hold_an_idle_detach(&ops, &host, &name);

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("an apply over an entry releasing for idleness is admitted");
        ops.block_detach.store(false, Ordering::SeqCst);
        ops.detach_release.store(true, Ordering::SeqCst);

        applied(answer_of(pending));
        assert_eq!(ops.detaches.load(Ordering::SeqCst), 1);
        assert_eq!(
            ops.attaches.load(Ordering::SeqCst),
            2,
            "the apply did not run over a re-attach"
        );
        drop(host);
    }

    // Trust-withholding vault re-arms nothing and answers the queue Unattached.
    {
        let ops = Arc::new(FakeOps::default());
        ops.withholds_trust.store(true, Ordering::SeqCst);
        let name = VaultName::new("notes").unwrap();
        let host = host_without_ambient_polling(Arc::clone(&ops), Roots::Absent(&[&name]), 1);
        drop(host.demand(&name).unwrap());
        wait_for_state(
            &host,
            &name,
            TrustState::untrusted(UntrustedReason::schema_unreadable(
                "this fake withholds trust",
            )),
        );
        hold_an_idle_detach(&ops, &host, &name);

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        ops.block_detach.store(false, Ordering::SeqCst);
        ops.detach_release.store(true, Ordering::SeqCst);

        assert_eq!(
            not_applied_cause(answer_of(pending)).runless(),
            ReadRefusal::NotServing(Demand::State(TrustState::Unattached)).answer(&name)
        );
        assert_eq!(ops.attaches.load(Ordering::SeqCst), 1);
        drop(host);
    }
}

/// **Applies queued during an attach, recovery, rebuild, or schema reload run
/// only once trust and a reader stand (or refuse during a rebuild).**
#[test]
fn apply_queued_behind_attach_recovery_rebuild_or_schema_reload() {
    // Attach from nothing.
    {
        let ops = Arc::new(FakeOps::default());
        let name = VaultName::new("notes").unwrap();
        let host = host_without_ambient_polling(Arc::clone(&ops), Roots::Absent(&[&name]), 1);
        ops.block_attach.store(true, Ordering::SeqCst);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        wait_for_flag("attach_started", &ops.attach_started);
        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        ops.block_reconcile_at.store(1, Ordering::SeqCst);
        ops.attach_release.store(true, Ordering::SeqCst);
        the_turn_runs_ahead_of_the_queue(&ops, &host, &name, 1);
        applied(answer_of(pending));
        assert_eq!(ops.applies_ran.lock().unwrap()[0].reconciles, 1, "attach");
        drop(host);
    }

    // Recovery after watcher loss.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.terminal_reconcile.store(true, Ordering::SeqCst);
        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        poll_watchers(&host.shared);
        wait_for_state(
            &host,
            &name,
            TrustState::untrusted(watcher_lost(WatchError::Backend("lost".into()))),
        );
        ops.block_recover.store(true, Ordering::SeqCst);
        let recovering = host.demand(&name).unwrap();
        wait_for_flag("recover_started", &ops.recover_started);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        ops.block_reconcile_at.store(2, Ordering::SeqCst);
        ops.recover_release.store(true, Ordering::SeqCst);
        the_turn_runs_ahead_of_the_queue(&ops, &host, &name, 2);
        applied(answer_of(pending));
        assert_eq!(ops.applies_ran.lock().unwrap()[0].reconciles, 2, "recovery");
        drop((recovering, lease, host));
    }

    // Rebuild refuses admission until Ready, then subsequent apply runs.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        arrange_for(&ops.damaged_reconcile_at, &name);
        ops.block_rebuild.store(true, Ordering::SeqCst);
        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        poll_watchers(&host.shared);
        wait_for_flag("rebuild_started", &ops.rebuild_started);
        let damaged = TrustState::untrusted(UntrustedReason::store_damaged_rebuilding(
            "the database disk image is malformed",
        ));
        assert_eq!(
            host.admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
                .expect_err("an apply was admitted over a rebuild"),
            ReadRefusal::NotServing(Demand::State(damaged)).answer(&name)
        );
        ops.rebuild_release.store(true, Ordering::SeqCst);
        wait_for_state(&host, &name, TrustState::Ready);
        applied(answer_of(
            host.admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
                .expect("admitted"),
        ));
        drop((lease, host));
    }

    // Schema reload hands claim to queued apply whose intake derives end-drain facts.
    {
        let ops = Arc::new(FakeOps::default());
        ops.reload_supported.store(true, Ordering::SeqCst);
        ops.reload_schema_changed.store(true, Ordering::SeqCst);
        let (host, name, lease) = a_ready_vault(&ops);
        let host = Arc::new(host);
        ops.block_schema_reload.store(true, Ordering::SeqCst);
        let reload = reload_on_a_thread(&host, &name, false);
        wait_for_flag("reload_started", &ops.reload_started);
        assert_eq!(
            host.reload(&name),
            Err(ReloadRefusal::Busy),
            "a second reload during the activation"
        );
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("an apply over a reloading entry is admitted");
        let intake = ops.reconciles.load(Ordering::SeqCst) + 1;
        ops.hold_reconciles_from.store(intake, Ordering::SeqCst);
        ops.facts_on_next_polls.store(1, Ordering::SeqCst);

        ops.reload_release.store(true, Ordering::SeqCst);
        reload
            .join()
            .unwrap()
            .expect("the host is running")
            .expect("the reload applied");
        wait_for_reconciles(&ops, intake, "the apply's intake to begin");
        assert!(
            ops.applies_ran.lock().unwrap().is_empty(),
            "the apply ran ahead of its own intake"
        );
        ops.later_reconcile_release.store(true, Ordering::SeqCst);
        applied(answer_of(pending));
        let when = ops.applies_ran.lock().unwrap()[0];
        assert!(when.reader_stood, "the apply ran with no reader standing");
        assert_eq!(
            when.reconciles, intake,
            "the apply's intake did not derive the end drain's fact ahead of it"
        );
        drop(lease);
    }
}

/// **A turn's hand-off into a full job queue marks the queued apply ahead of
/// due maintenance and retries through the marker.**
#[test]
fn full_job_queue_handoff_prioritizes_apply_and_retries_through_marker() {
    for maintenance_due in [true, false] {
        let ops = Arc::new(FakeOps::default());
        let (host, a, pending, leases) =
            an_apply_handed_off_into_a_full_queue(&ops, maintenance_due);
        assert!(
            matches!(
                host.shared
                    .entries
                    .get(&a)
                    .unwrap()
                    .gate
                    .lock()
                    .unwrap()
                    .claim
                    .marker(),
                Some(Job::Apply(..))
            ),
            "maintenance_due={maintenance_due}: marker was not the queued apply"
        );
        assert!(
            ops.applies_ran.lock().unwrap().is_empty(),
            "the apply ran with no retry to send it"
        );
        retry_pending_dispatches(&host.shared);
        applied(answer_of(pending));
        let ran = ops.applies_ran.lock().unwrap();
        assert_eq!(ran.len(), 1);
        if maintenance_due {
            assert_eq!(
                ran[0].maintenances, 0,
                "the due maintenance ran ahead of the queued apply"
            );
        }
        drop((leases, host));
    }
}

/// **Case 13: `vault unregister` and `vault set` refuse as held while an
/// apply is queued or running, and an explicit reload refuses while applies
/// are queued.**
#[test]
fn registration_changes_refuse_as_held_while_an_apply_is_queued_or_running() {
    let ops = Arc::new(FakeOps::default());
    let (host, name, lease) = a_ready_vault(&ops);
    hold_a_reconcile_turn(&ops, &host);
    ops.block_apply.store(true, Ordering::SeqCst);
    let pending = host
        .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
        .expect("admitted");

    registration_changes_refuse_as_held(&host, &name);
    assert!(
        matches!(host.reload(&name), Err(ReloadRefusal::Busy)),
        "an explicit reload was not refused while an apply was queued"
    );

    ops.reconcile_release.store(true, Ordering::SeqCst);
    wait_for_flag("apply_started", &ops.apply_started);
    registration_changes_refuse_as_held(&host, &name);

    ops.apply_release.store(true, Ordering::SeqCst);
    applied(answer_of(pending));
    assert!(host.shared.entries.get(&name).is_some());
    drop((lease, host));
}

/// **A park teardown stops an apply that has not begun publishing, whereas an
/// apply already publishing finishes its publication and changeset before its
/// leg returns coverage.**
#[cfg(unix)]
#[test]
fn teardown_stops_pre_publication_apply_while_publishing_apply_finishes() {
    // Before publication: stands down and answers not applied with park + plan.
    {
        let scratch = temp_base("apply-stopped-at-a-teardown");
        let ops = Arc::new(FakeOps::default());
        let (host, name, root, lease) = a_ready_vault_on_disk(&ops, &scratch);
        ops.block_apply.store(true, Ordering::SeqCst);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        wait_for_flag("apply_started", &ops.apply_started);

        let parked = park_entry(&host, &name, &root, Park::DuplicateRoot);
        ops.apply_release.store(true, Ordering::SeqCst);
        let refused = answer_of(pending).expect_err("the apply published over a teardown");
        match refused.detail() {
            ErrorDetail::ApplyNotRun {
                cause,
                plan: Some(plan),
                ..
            } => {
                assert_eq!(cause.detail(), &parked);
                assert_eq!(plan, &the_plan(&name));
            }
            other => panic!("the apply answered {other:?}"),
        }
        assert_eq!(ops.applies_stood_down.load(Ordering::SeqCst), 1);
        drop((lease, host));
    }

    // After publication began: finishes and commits before detaching coverage.
    {
        let scratch = temp_base("apply-finishing-over-a-teardown");
        let ops = Arc::new(FakeOps::default());
        let (host, name, root, lease) = a_ready_vault_on_disk(&ops, &scratch);
        ops.block_apply_publishing.store(true, Ordering::SeqCst);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        wait_for_flag("apply_publishing_started", &ops.apply_publishing_started);

        park_entry(&host, &name, &root, Park::DuplicateRoot);
        assert_eq!(
            ops.detaches.load(Ordering::SeqCst),
            0,
            "the park gave the coverage back under a publishing apply"
        );
        ops.apply_publishing_release.store(true, Ordering::SeqCst);
        match applied(answer_of(pending)) {
            ApplyReport::Applied { changeset, .. } => {
                assert_eq!(changeset, ChangesetOutcome::Committed);
            }
            other => panic!("the apply answered {other:?}"),
        }
        assert_eq!(ops.applies_stood_down.load(Ordering::SeqCst), 0);
        wait_until(
            "the leg to give the coverage back",
            lifecycle_wait_budget(),
            || match ops.detaches.load(Ordering::SeqCst) {
                1 => Observed::Met(()),
                detaches => Observed::pending(format!("{detaches} detaches")),
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));
        drop((lease, host));
    }
}

/// **Apply admission retries reader minting over a `Ready` entry, refuses when
/// minting fails again, and answers queued applies `ReaderUnavailable` when a
/// preceding attach fails to mint.**
#[test]
fn apply_reader_mint_retry_refusal_and_queued_attach_mint_failure() {
    // Ready entry whose mint failed retries mint on admission and succeeds.
    {
        let ops = Arc::new(FakeOps::default());
        ops.reader_mint_fails.store(true, Ordering::SeqCst);
        let (host, name, lease) = a_ready_vault(&ops);
        ops.reader_mint_fails.store(false, Ordering::SeqCst);

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        for _ in 0..3 {
            dispatcher_tick(&host.shared, Instant::now());
        }
        applied(answer_of(pending));
        drop((lease, host));
    }

    // Mint failing again refuses admission with ReaderUnavailable and queues nothing.
    {
        let ops = Arc::new(FakeOps::default());
        ops.reader_mint_fails.store(true, Ordering::SeqCst);
        let (host, name, lease) = a_ready_vault(&ops);

        let refused = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect_err("an apply over an entry no reader can serve was admitted");
        assert_eq!(
            refused,
            ReadRefusal::ReaderUnavailable(ReaderUnavailable::new(
                "this coverage mints no read handle"
            ))
            .answer(&name)
        );
        let state = host.shared.entries.get(&name).unwrap();
        assert!(state.gate.lock().unwrap().applies.is_empty());
        assert!(ops.applies_ran.lock().unwrap().is_empty());
        drop((lease, host));
    }

    // Apply queued behind an attach whose mint fails is answered ReaderUnavailable.
    {
        let ops = Arc::new(FakeOps::default());
        let name = VaultName::new("notes").unwrap();
        let host = host_without_ambient_polling(Arc::clone(&ops), Roots::Absent(&[&name]), 1);
        ops.reader_mint_fails.store(true, Ordering::SeqCst);
        ops.block_attach.store(true, Ordering::SeqCst);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("an apply over an unattached vault is admitted");
        wait_for_flag("attach_started", &ops.attach_started);
        ops.attach_release.store(true, Ordering::SeqCst);

        assert_eq!(
            not_applied_cause(answer_of(pending)).runless(),
            ReadRefusal::ReaderUnavailable(ReaderUnavailable::new(
                "this coverage mints no read handle"
            ))
            .answer(&name)
        );
        assert_eq!(host.state_without_run(&name), answered(TrustState::Ready));
        assert!(ops.applies_ran.lock().unwrap().is_empty());
        drop(host);
    }
}

/// **Read damage carried to a running turn or pending apply claim publishes
/// with its rebuild, answers queued applies not applied, and refuses new
/// admissions at once.**
#[test]
fn read_damage_carried_before_or_during_turn_and_admission_refusal() {
    // Carried to a turn hand-on: publishes with rebuild and answers queued apply.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let hold = host
            .begin_read(&name)
            .expect("a ready entry answers a read");
        hold_a_reconcile_turn(&ops, &host);
        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        owe_maintenance(&host, &ops, &name);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        let refusal = host.withdraw_for_read_damage(&hold, "the store is damaged".to_string());
        assert!(
            !matches!(
                refusal,
                ReadRefusal::NotServing(Demand::State(TrustState::Untrusted { .. }))
            ),
            "the read published the damage beneath the turn"
        );
        drop(hold);

        ops.block_rebuild.store(true, Ordering::SeqCst);
        ops.reconcile_release.store(true, Ordering::SeqCst);
        let damaged = TrustState::untrusted(UntrustedReason::store_damaged_rebuilding(
            "the store is damaged",
        ));
        assert_eq!(
            not_applied_cause(answer_of(pending)).runless(),
            ReadRefusal::NotServing(Demand::State(damaged)).answer(&name)
        );
        wait_for_flag("rebuild_started", &ops.rebuild_started);
        assert_eq!(
            ops.maintenances.load(Ordering::SeqCst),
            0,
            "a maintenance scan ran over the damage the read met"
        );
        assert!(ops.applies_ran.lock().unwrap().is_empty());
        ops.rebuild_release.store(true, Ordering::SeqCst);
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }

    // Carried to an apply's claim before its job runs: publishes and rebuilds without intake.
    {
        let ops = Arc::new(FakeOps::default());
        let name = VaultName::new("a").unwrap();
        let holding = VaultName::new("b").unwrap();
        let host =
            host_without_ambient_polling(Arc::clone(&ops), Roots::Absent(&[&name, &holding]), 1);
        let lease = host.demand(&name).unwrap();
        wait_for_state(&host, &name, TrustState::Ready);
        let hold = host
            .begin_read(&name)
            .expect("a ready entry answers a read");
        ops.block_attach.store(true, Ordering::SeqCst);
        let holding_lease = host.demand(&holding).unwrap();
        wait_for_flag("attach_started", &ops.attach_started);

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        let _ = host.withdraw_for_read_damage(&hold, "the store is damaged".to_string());
        drop(hold);
        arrange_for(&ops.continuous_fact_handoff_for, &name);
        let reconciled = ops.reconciles.load(Ordering::SeqCst);
        ops.block_rebuild.store(true, Ordering::SeqCst);
        ops.block_attach.store(false, Ordering::SeqCst);
        ops.attach_release.store(true, Ordering::SeqCst);

        let damaged = TrustState::untrusted(UntrustedReason::store_damaged_rebuilding(
            "the store is damaged",
        ));
        assert_eq!(
            not_applied_cause(answer_of(pending)).runless(),
            ReadRefusal::NotServing(Demand::State(damaged)).answer(&name)
        );
        wait_for_flag("rebuild_started", &ops.rebuild_started);
        assert!(ops.applies_ran.lock().unwrap().is_empty());
        assert_eq!(
            ops.reconciles.load(Ordering::SeqCst),
            reconciled,
            "the apply's intake derived into the damaged store"
        );
        *ops.continuous_fact_handoff_for.lock().unwrap() = None;
        ops.rebuild_release.store(true, Ordering::SeqCst);
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, holding_lease, host));
    }

    // Apply arriving over damage carried to a running turn is refused at once.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let hold = host
            .begin_read(&name)
            .expect("a ready entry answers a read");
        hold_a_reconcile_turn(&ops, &host);
        let _ = host.withdraw_for_read_damage(&hold, "the store is damaged".to_string());
        drop(hold);

        let refused = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect_err("an apply over carried damage was admitted");
        assert_eq!(
            refused,
            ReadRefusal::ReaderUnavailable(ReaderUnavailable::new(
                "the store found its derived data damaged while other work held this entry; the \
                 entry rebuilds it when that work ends",
            ))
            .answer(&name)
        );
        assert!(
            host.shared
                .entries
                .get(&name)
                .unwrap()
                .gate
                .lock()
                .unwrap()
                .applies
                .is_empty()
        );
        ops.block_rebuild.store(true, Ordering::SeqCst);
        ops.reconcile_release.store(true, Ordering::SeqCst);
        wait_for_flag("rebuild_started", &ops.rebuild_started);
        ops.rebuild_release.store(true, Ordering::SeqCst);
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }
}

/// **Damage or lost maintainership met during apply intake, snapshot planning,
/// or execution triggers the proper rebuild or release and answers the apply.**
#[test]
fn damage_or_lost_maintainership_during_apply_intake_snapshot_or_execution() {
    // Read damage met during apply intake stops apply before planning.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let entry = host.shared.entries.get(&name).unwrap();
        let hold = host
            .begin_read(&name)
            .expect("a ready entry answers a read");
        ops.block_reconcile.store(true, Ordering::SeqCst);
        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        wait_for_flag("reconcile_started", &ops.reconcile_started);
        assert!(
            entry.gate.lock().unwrap().running_apply.is_some(),
            "the reconcile running is not the apply's intake"
        );

        let _ = host.withdraw_for_read_damage(&hold, "the store is damaged".to_string());
        drop(hold);
        ops.block_rebuild.store(true, Ordering::SeqCst);
        ops.reconcile_release.store(true, Ordering::SeqCst);

        let damaged = TrustState::untrusted(UntrustedReason::store_damaged_rebuilding(
            "the store is damaged",
        ));
        assert_eq!(
            not_applied_cause(answer_of(pending)).runless(),
            ReadRefusal::NotServing(Demand::State(damaged)).answer(&name)
        );
        wait_for_flag("rebuild_started", &ops.rebuild_started);
        assert!(
            ops.applies_ran.lock().unwrap().is_empty(),
            "the apply ran over the damage its intake met"
        );
        ops.rebuild_release.store(true, Ordering::SeqCst);
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }

    // Apply's own snapshot meets damage: publishes damage, rebuilds, answers not applied.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.damage_in_apply.store(true, Ordering::SeqCst);
        ops.block_rebuild.store(true, Ordering::SeqCst);

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        let damaged = TrustState::untrusted(UntrustedReason::store_damaged_rebuilding(
            "the store is damaged",
        ));
        assert_eq!(
            not_applied_cause(answer_of(pending)).runless(),
            ReadRefusal::NotServing(Demand::State(damaged)).answer(&name)
        );
        wait_for_flag("rebuild_started", &ops.rebuild_started);
        ops.rebuild_release.store(true, Ordering::SeqCst);
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }

    // Read damage carried to a running apply publishes rebuild ahead of pending facts.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let hold = host
            .begin_read(&name)
            .expect("a ready entry answers a read");
        ops.block_apply.store(true, Ordering::SeqCst);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        wait_for_flag("apply_started", &ops.apply_started);
        let reconciled = ops.reconciles.load(Ordering::SeqCst);
        let _ = host.withdraw_for_read_damage(&hold, "the store is damaged".to_string());
        drop(hold);
        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        ops.block_rebuild.store(true, Ordering::SeqCst);
        ops.apply_release.store(true, Ordering::SeqCst);

        applied(answer_of(pending));
        wait_for_flag("rebuild_started", &ops.rebuild_started);
        assert_eq!(
            ops.reconciles.load(Ordering::SeqCst),
            reconciled,
            "a reconcile turn ran over the damage the read met"
        );
        ops.rebuild_release.store(true, Ordering::SeqCst);
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }

    // Lost maintainership in apply leg releases coverage, re-attaches, answers not applied.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.lost_apply.store(true, Ordering::SeqCst);
        ops.block_attach.store(true, Ordering::SeqCst);

        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        assert_eq!(
            not_applied_cause(answer_of(pending)).runless(),
            ReadRefusal::NotServing(Demand::State(TrustState::warming(
                WarmingPhase::InstallingCoverage,
                0,
                None,
                0,
                None
            )))
            .answer(&name)
        );
        assert_eq!(
            ops.detaches.load(Ordering::SeqCst),
            1,
            "the lost maintainership did not release the coverage"
        );
        assert!(
            ops.applies_ran.lock().unwrap().is_empty(),
            "the apply planned past its lost maintainership"
        );
        wait_for_flag("attach_started", &ops.attach_started);
        ops.block_attach.store(false, Ordering::SeqCst);
        ops.attach_release.store(true, Ordering::SeqCst);
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }
}

/// Production ops whose apply, once it has published and failed its
/// changeset, holds its leg until the case releases it, so a teardown can
/// move the entry past the leg while the apply's heal is still in hand.
struct HeldAfterItsChangeset {
    inner: crate::production::ProductionEntryOps,
    ended: std::sync::atomic::AtomicBool,
    release: std::sync::atomic::AtomicBool,
}

impl EntryOps for Arc<HeldAfterItsChangeset> {
    type Attachment = crate::production::ProductionAttachment;
    fn sweep_unregistered(&self, registered: &[VaultName]) {
        self.inner.sweep_unregistered(registered);
    }
    fn attach(
        &self,
        registration: &Registration,
        progress: &ProgressReporter<Self::Attachment>,
    ) -> Result<Self::Attachment, JobFailure> {
        self.inner.attach(registration, progress)
    }
    fn reconcile(
        &self,
        name: &VaultName,
        attachment: &mut Self::Attachment,
        work: ReconcileWork,
        progress: &ProgressReporter<Self::Attachment>,
    ) -> Result<(), JobFailure> {
        self.inner.reconcile(name, attachment, work, progress)
    }
    fn recover(
        &self,
        name: &VaultName,
        attachment: &mut Self::Attachment,
        progress: &ProgressReporter<Self::Attachment>,
    ) -> Result<(), JobFailure> {
        self.inner.recover(name, attachment, progress)
    }
    fn rebuild(
        &self,
        name: &VaultName,
        attachment: Self::Attachment,
        progress: &ProgressReporter<Self::Attachment>,
    ) -> Result<Self::Attachment, JobFailure> {
        self.inner.rebuild(name, attachment, progress)
    }
    fn poll(
        &self,
        name: &VaultName,
        attachment: &mut Self::Attachment,
    ) -> Result<Option<norn_fs::Batch>, JobFailure> {
        self.inner.poll(name, attachment)
    }
    fn detach(&self, name: &VaultName, attachment: Self::Attachment) {
        self.inner.detach(name, attachment)
    }
    fn discard(&self, name: &VaultName) {
        self.inner.discard(name)
    }
    fn count_leg_mint(&self, statements: u64) {
        self.inner.count_leg_mint(statements);
    }
    fn active_fingerprints(&self, attachment: &Self::Attachment) -> Option<ActiveFingerprints> {
        self.inner.active_fingerprints(attachment)
    }
    fn control_root(&self, attachment: &Self::Attachment) -> Option<std::path::PathBuf> {
        self.inner.control_root(attachment)
    }
    fn active_content_model(&self, attachment: &Self::Attachment) -> Arc<ContentModel> {
        self.inner.active_content_model(attachment)
    }
    fn plan_ground(&self, attachment: &Self::Attachment) -> Option<PlanGround> {
        self.inner.plan_ground(attachment)
    }
    fn apply(
        &self,
        name: &VaultName,
        attachment: &mut Self::Attachment,
        command: norn_wire::Verb,
        plan: crate::Asked,
        progress: &ApplyProgress,
        reporter: &ProgressReporter<Self::Attachment>,
    ) -> Result<ApplyEnd, JobFailure> {
        let ended = self
            .inner
            .apply(name, attachment, command, plan, progress, reporter);
        self.ended.store(true, Ordering::SeqCst);
        wait_for_flag("the case to release the apply", &self.release);
        ended
    }
}

/// **An apply whose changeset failed after it published, over an entry a
/// park moved past its leg, leaves the store to the attach that serves the
/// entry again, and that attach derives what the apply published.**
#[cfg(unix)]
#[test]
fn an_apply_healing_over_a_park_is_healed_by_the_attach_that_serves_again() {
    let _watcher = norn_testkit::isolation::Lease::hold(
        norn_testkit::isolation::REAL_WATCHER,
        norn_testkit::isolation::acquisition_budget(lifecycle_wait_budget()),
    );
    let scratch = temp_base("apply-healing-over-a-park");
    let name = VaultName::new("notes").unwrap();
    let root = scratch.root().join("notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(root.join(".norn/schema.yaml"), "version: 1\n").unwrap();
    std::fs::write(root.join("note.md"), "status draft\n").unwrap();
    std::fs::write(root.join("other.md"), "other\n").unwrap();
    let dirs =
        norn_config::ConfigDirs::new(scratch.root().join("config"), scratch.root().join("data"))
            .unwrap();
    // An apply is recorded in the history the registry file names.
    norn_config::registry::mutate(&dirs, |registry| {
        registry.insert(RegistryEntry::new(
            name.clone(),
            VaultRoot::new(&root).unwrap(),
        ));
        Ok(())
    })
    .unwrap();
    let database = dirs.derived_dir(&name).join("store.sqlite3");
    let order = crate::production::stored_path_order(
        norn_fs::PathNormalizer::detect(&root)
            .unwrap()
            .case_sensitivity(),
    );
    let ops = Arc::new(HeldAfterItsChangeset {
        inner: crate::production::ProductionEntryOps::new(
            dirs,
            crate::production::ProductionPolicy::new(2, 2).unwrap(),
        ),
        ended: std::sync::atomic::AtomicBool::new(false),
        release: std::sync::atomic::AtomicBool::new(false),
    });
    let host = Host::new(
        Roots::Created(&[(&name, root.as_path())]).registry(),
        Arc::clone(&ops),
        no_ambient_poll_policy(1),
    )
    .unwrap();
    let lease = host.demand(&name).unwrap();
    wait_for_state(&host, &name, TrustState::Ready);

    let open = || norn_store::Store::open(&database, order, crate::DERIVATION_VERSION).unwrap();
    let stored_hash = |path: &str| {
        open()
            .begin_request()
            .stored_document(&norn_store::DocumentPath::new(path).unwrap())
            .unwrap()
            .map(|row| {
                row.content_hash
                    .expect("a readable fixture has a content hash")
            })
    };
    let hash_of = |bytes: &[u8]| Some(norn_fs::ContentHash::of(bytes).to_string());
    let out_of_band = |sql: &str| match norn_db::connect(&database).unwrap() {
        norn_db::Attempt::Connected(connection) => connection.execute_batch(sql).unwrap(),
        norn_db::Attempt::Unreadable { detail } => panic!("the store is unreadable: {detail}"),
    };
    out_of_band(
        "CREATE TRIGGER refuse_every_write BEFORE UPDATE ON documents \
         BEGIN SELECT RAISE(ABORT, 'induced'); END;",
    );

    let plan = norn_wire::AuthoredPlan::new(
        VaultAddress::name(name.clone()),
        vec![norn_wire::Operation::new(
            norn_wire::OperationKind::str_replace(
                norn_wire::DocumentPath::new("note.md").unwrap(),
                "draft",
                "final",
            ),
        )],
    );
    let pending = host
        .admit_apply(
            &name,
            norn_wire::Verb::Apply,
            norn_wire::PlanDocument::operations(plan),
        )
        .expect("admitted");
    wait_for_flag("the apply to end", &ops.ended);
    out_of_band("DROP TRIGGER refuse_every_write;");
    refuse_conflict(&host.shared, &conflict_over(&name));
    ops.release.store(true, Ordering::SeqCst);
    match applied(answer_of(pending)) {
        ApplyReport::Applied { changeset, .. } => {
            assert_eq!(changeset, ChangesetOutcome::Healing);
        }
        other => panic!("the apply answered {other:?}"),
    }
    assert_eq!(
        std::fs::read_to_string(root.join("note.md")).unwrap(),
        "status final\n"
    );
    wait_until(
        "the leg to give the coverage back",
        lifecycle_wait_budget(),
        || {
            let entry = host.shared.entries.get(&name).unwrap();
            let state = entry.gate.lock().unwrap();
            match &state.trust {
                TrustState::Unattached if !state.coverage.in_hand() => Observed::Met(()),
                trust => Observed::pending(format!("the entry stands at {trust:?}")),
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
    assert_eq!(
        stored_hash("note.md"),
        hash_of(b"status draft\n"),
        "something healed the store before an attach served the entry again"
    );

    let again = host.demand(&name).unwrap();
    wait_for_state(&host, &name, TrustState::Ready);
    assert_eq!(stored_hash("note.md"), hash_of(b"status final\n"));
    assert_eq!(stored_hash("other.md"), hash_of(b"other\n"));
    drop((again, lease, host));
}

/// **`PendingApply::abandon` covers pre-publication, publishing, queued, and
/// already-answered applies, and `wait_until` hands the handle back at its
/// deadline without losing the answer.**
#[test]
fn pending_apply_abandon_and_wait_until_boundaries() {
    // Abandoned before publication stands down and answers not run with plan.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.block_apply.store(true, Ordering::SeqCst);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        wait_for_flag("apply_started", &ops.apply_started);

        let refused = pending
            .abandon(stopping())
            .expect_err("an abandoned apply answered as applied");
        match refused.detail() {
            ErrorDetail::ApplyNotRun {
                cause,
                plan: Some(plan),
                ..
            } => {
                assert_eq!(cause, &stopping());
                assert_eq!(plan, &the_plan(&name));
            }
            other => panic!("the abandoned apply answered {other:?}"),
        }
        ops.apply_release.store(true, Ordering::SeqCst);
        wait_until(
            "the abandoned apply to stand down",
            lifecycle_wait_budget(),
            || match ops.applies_stood_down.load(Ordering::SeqCst) {
                1 => Observed::Met(()),
                stood => Observed::pending(format!("{stood} stood down")),
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));

        ops.block_apply.store(false, Ordering::SeqCst);
        applied(answer_of(
            host.admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
                .expect("admitted"),
        ));
        assert_eq!(ops.applies_stood_down.load(Ordering::SeqCst), 1);
        drop((lease, host));
    }

    // Abandoned after publication began answers outcome unknown and finishes.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.block_apply_publishing.store(true, Ordering::SeqCst);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        wait_for_flag("apply_publishing_started", &ops.apply_publishing_started);

        let refused = pending
            .abandon(stopping())
            .expect_err("a publishing apply answered as applied");
        match refused.detail() {
            ErrorDetail::ApplyOutcomeUnknown { plan, .. } => assert_eq!(plan, &the_plan(&name)),
            other => panic!("the abandoned apply answered {other:?}"),
        }
        assert_eq!(refused.code(), &ReasonCode::HostApplyOutcomeUnknown);
        ops.apply_publishing_release.store(true, Ordering::SeqCst);
        let entry = host.shared.entries.get(&name).unwrap();
        wait_until(
            "the publishing apply to finish and give the claim back",
            lifecycle_wait_budget(),
            || {
                if entry.gate.lock().unwrap().claim.is_held() {
                    Observed::pending("the claim is held")
                } else {
                    Observed::Met(())
                }
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));
        assert_eq!(ops.applies_ran.lock().unwrap().len(), 1);
        assert_eq!(ops.applies_stood_down.load(Ordering::SeqCst), 0);
        drop((lease, host));
    }

    // Queued apply abandoned answers not run without a plan and stands down.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.block_apply.store(true, Ordering::SeqCst);
        let running = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        wait_for_flag("apply_started", &ops.apply_started);
        let queued = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");

        let refused = queued
            .abandon(stopping())
            .expect_err("a queued apply answered as applied");
        match refused.detail() {
            ErrorDetail::ApplyNotRun {
                cause, plan: None, ..
            } => assert_eq!(cause, &stopping()),
            other => panic!("the abandoned queued apply answered {other:?}"),
        }
        ops.block_apply.store(false, Ordering::SeqCst);
        ops.apply_release.store(true, Ordering::SeqCst);
        applied(answer_of(running));
        wait_until(
            "the abandoned queued apply to stand down",
            lifecycle_wait_budget(),
            || match ops.applies_stood_down.load(Ordering::SeqCst) {
                1 => Observed::Met(()),
                stood => Observed::pending(format!("{stood} stood down")),
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));
        drop((lease, host));
    }

    // Already-answered apply keeps its answer when abandoned.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let mut pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        wait_for_an_apply(&ops);
        pending.await_reply();
        applied(pending.abandon(stopping()));
        drop((lease, host));
    }

    // wait_until returns handle at deadline and a subsequent wait_until takes the answer.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.block_apply.store(true, Ordering::SeqCst);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        wait_for_flag("apply_started", &ops.apply_started);

        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(20);
        let Err(pending) = pending.wait_until(deadline) else {
            panic!("a blocked apply answered before its release");
        };
        assert!(std::time::Instant::now() >= deadline);
        ops.apply_release.store(true, Ordering::SeqCst);
        let mut pending = pending;
        let budget = std::time::Instant::now() + lifecycle_wait_budget().work();
        let answer = loop {
            match pending
                .wait_until(std::time::Instant::now() + std::time::Duration::from_millis(100))
            {
                Ok(answer) => break answer,
                Err(again) => {
                    assert!(std::time::Instant::now() < budget, "no answer in budget");
                    pending = again;
                }
            }
        };
        applied(answer);
        drop((lease, host));
    }
}
