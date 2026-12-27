//! The reload admission's lifecycle cases: a reload of either mode runs over
//! a vault that serves or settles a change, waits behind the vault's own
//! routine work — a watcher poll, a maintenance leg or a reconcile turn —
//! folds the facts that work left before it reads its candidate, publishes
//! `Ready` only where its end leaves nothing, and refuses at once on explicit
//! work.
//!
//! The hosts here run no ambient dispatcher tick inside a case, so the poll or
//! the leg a case holds open is the one the case drove, and a waiting reload
//! is read off the entry's claim rather than inferred from a reply that has
//! not come yet.

use super::*;

/// What a reload's asker is answered.
type Answer = Result<ReloadJudgment, ReloadRefusal>;

/// The answer `vault/reload-busy` renders from: the entry serves or settles
/// a change, and explicit work holds it.
fn busy() -> Answer {
    Err(ReloadRefusal::Busy)
}

/// The answer a reload that ran over the fake's attachment gets.
fn judged() -> Answer {
    Ok(fake_judgment(ReloadOutcome::ConfigOnly))
}

/// A host the case shares with the thread a reload is asked on.
type SharedHost = Arc<Host<Arc<FakeOps>>>;

/// A host over one vault with no ambient tick, holding the vault `Ready` and
/// quiet over an attachment that holds a reload.
fn a_ready_vault(ops: &Arc<FakeOps>) -> (SharedHost, VaultName, DemandLease<Arc<FakeOps>>) {
    a_ready_vault_settling_within(ops, crate::READ_SETTLE_BOUND)
}

/// [`a_ready_vault`], whose reads settle within `read_settle_bound`: a case
/// whose read must answer before its bound names one past the case's own
/// wait budget, so a read that answers only at its bound fails the case.
fn a_ready_vault_settling_within(
    ops: &Arc<FakeOps>,
    read_settle_bound: Duration,
) -> (SharedHost, VaultName, DemandLease<Arc<FakeOps>>) {
    ops.reload_supported.store(true, Ordering::SeqCst);
    let (host, name) = fixture_settling_within(Arc::clone(ops), read_settle_bound);
    let host = Arc::new(host);
    let lease = host.demand(&name).unwrap();
    wait_for_state(&host, &name, TrustState::Ready);
    wait_for_a_quiet_entry(&host, &name);
    (host, name, lease)
}

/// A resolved plan of no transitions for `name`: the fake applies it as it
/// stands.
fn a_plan(name: &VaultName) -> norn_wire::PlanDocument {
    norn_wire::PlanDocument::resolved(norn_wire::ResolvedPlan::new(
        norn_wire::VaultAddress::name(name.clone()),
        norn_wire::RootIdentity::from_device_and_inode(1, 1),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    ))
}

/// Hold a maintenance leg open over `name`, answering once it runs.
fn hold_a_maintenance_leg(host: &Host<Arc<FakeOps>>, ops: &FakeOps, name: &VaultName) {
    // The block stands before the owe: the owe wakes the background
    // scheduler, which may start the leg before the next statement runs.
    arrange_for(&ops.block_maintenance_at, name);
    owe_maintenance(host, ops, name);
    wait_for_flag("maintenance_started", &ops.maintenance_started);
}

/// Hold a watcher poll open over the host's one vault, on a thread of its
/// own, answering once the poll holds the claim.
fn hold_a_poll(host: &Host<Arc<FakeOps>>, ops: &FakeOps) -> thread::JoinHandle<()> {
    ops.block_poll.store(true, Ordering::SeqCst);
    let shared = Arc::clone(&host.shared);
    let poll = thread::spawn(move || poll_watchers(&shared));
    wait_for_flag("poll_started", &ops.poll_started);
    poll
}

/// Ask a reload of `name` — a dry run where `dry_run` — on a thread of its
/// own, and answer its receiver once the entry records it waiting. A reload
/// answered at once fails the case with what it was answered.
fn a_waiting_reload(host: &SharedHost, name: &VaultName, dry_run: bool) -> mpsc::Receiver<Answer> {
    let (sent, answer) = mpsc::channel();
    let asking = Arc::clone(host);
    let asked = name.clone();
    thread::spawn(move || {
        let _ = sent.send(if dry_run {
            asking.judge_reload(&asked)
        } else {
            asking.reload(&asked)
        });
    });
    let entry = host.shared.entries.get(name).expect("the vault is served");
    wait_until("the reload to wait", lifecycle_wait_budget(), || {
        if let Ok(answered) = answer.try_recv() {
            return Observed::Met(Err(answered));
        }
        if entry.gate.lock().unwrap().claim.reload_waits() {
            Observed::Met(Ok(()))
        } else {
            Observed::pending("the reload is not recorded waiting")
        }
    })
    .unwrap_or_else(|failure| panic!("{failure}"))
    .unwrap_or_else(|answered| panic!("the reload was answered at once: {answered:?}"));
    answer
}

/// The answer a waiting reload's asker got, on the one budget.
fn answer_of(answer: &mpsc::Receiver<Answer>) -> Answer {
    wait_until(
        "the reload to be answered",
        lifecycle_wait_budget(),
        || match answer.try_recv() {
            Ok(answered) => Observed::Met(answered),
            Err(_) => Observed::pending("no answer yet"),
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"))
}

/// Wait for the fake to have run `expected` maintenance legs.
fn wait_for_maintenances(ops: &FakeOps, expected: usize) {
    wait_until(
        "the maintenance legs to run",
        lifecycle_wait_budget(),
        || {
            let ran = ops.maintenances.load(Ordering::SeqCst);
            if ran == expected {
                Observed::Met(())
            } else {
                Observed::pending(format!("{ran} maintenance legs so far"))
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
}

/// The answer a reload waiting behind routine work that lost maintainership
/// gets while the release that loss opened is still giving the coverage back.
fn releasing() -> Answer {
    Err(ReloadRefusal::Unavailable(Demand::State(
        TrustState::warming(WarmingPhase::ReleasingCoverage, 0, None, 0, None),
    )))
}

/// The healing a `Ready` vault settles a change under.
fn healing() -> TrustState {
    TrustState::warming(WarmingPhase::Healing, 0, None, 0, None)
}

/// The answer a reload whose drain met a watcher overflow gets: where the
/// entry then stands, its trust withdrawn until the rescan is reread.
fn overflowed() -> Answer {
    Err(ReloadRefusal::Unavailable(Demand::State(
        TrustState::untrusted(UntrustedReason::WatcherOverflow),
    )))
}

/// Hold a `Ready` vault settling an edit: a driven poll reports a fact, and
/// the reconcile turn it schedules is held open inside the fake. Only that
/// turn is held; the turns after it run.
fn hold_a_settling_turn(host: &SharedHost, ops: &Arc<FakeOps>, name: &VaultName) {
    let turn = ops.reconciles.load(Ordering::SeqCst) + 1;
    ops.block_reconcile_at.store(turn, Ordering::SeqCst);
    report_through_a_driven_poll(ops, host, name, &ops.off_thread_fact_poll_batches);
    wait_for_flag("reconcile_started", &ops.reconcile_started);
    assert_eq!(
        host.state_without_run(name),
        answered(healing()),
        "the edit did not leave the vault settling"
    );
}

/// Let the held turn end, its own drain meeting one more fact: the turn
/// leaves that fact pending, for whatever takes the claim at its end.
fn end_the_turn_leaving_a_fact(ops: &FakeOps) {
    ops.facts_on_next_polls.store(1, Ordering::SeqCst);
    ops.reconcile_release.store(true, Ordering::SeqCst);
}

/// Ask a reload of `name` — a dry run where `dry_run` — on a thread of its
/// own, answering its receiver at once.
fn ask_a_reload(host: &SharedHost, name: &VaultName, dry_run: bool) -> mpsc::Receiver<Answer> {
    let (sent, answer) = mpsc::channel();
    let asking = Arc::clone(host);
    let asked = name.clone();
    thread::spawn(move || {
        let _ = sent.send(if dry_run {
            asking.judge_reload(&asked)
        } else {
            asking.reload(&asked)
        });
    });
    answer
}

/// The reader `name`'s entry holds now, where one stands.
fn standing_reader(host: &SharedHost, name: &VaultName) -> Option<Arc<FakeReader>> {
    let entry = host.shared.entries.get(name).expect("the vault is served");
    let state = entry.gate.lock().unwrap();
    state.reader.as_ref().map(Arc::clone)
}

/// Hold a schema-changing activation of `name` open once it has closed the
/// reader, asked on a thread of its own; the reload's receiver comes back.
fn a_held_schema_activation(
    host: &SharedHost,
    ops: &FakeOps,
    name: &VaultName,
) -> mpsc::Receiver<Answer> {
    ops.reload_schema_changed.store(true, Ordering::SeqCst);
    ops.block_schema_reload.store(true, Ordering::SeqCst);
    let answer = ask_a_reload(host, name, false);
    wait_for_flag("reload_started", &ops.reload_started);
    assert!(
        standing_reader(host, name).is_none(),
        "the activation left the reader it closed standing"
    );
    answer
}

/// End a held schema activation with one fact for its end's drain, the
/// reconcile turn that follows held at its own release: answers that turn's
/// number once it has begun.
fn end_the_activation_leaving_a_fact(ops: &FakeOps) -> usize {
    let next_turn = ops.reconciles.load(Ordering::SeqCst) + 1;
    ops.hold_reconciles_from.store(next_turn, Ordering::SeqCst);
    ops.facts_on_next_polls.store(1, Ordering::SeqCst);
    ops.reload_release.store(true, Ordering::SeqCst);
    next_turn
}

/// What a schema activation whose pin the store refused is answered: the
/// candidate's own error, as the fake refuses it.
fn a_refused_pin() -> Answer {
    Err(ReloadRefusal::Core(ReloadError::SchemaApply(
        "the candidate could not be pinned".into(),
    )))
}

/// Arm the fake so the held turn over the named vault fails one way.
type ArmAFailure = fn(&FakeOps, &VaultName);

/// **A reload asked while a maintenance leg or watcher poll holds the claim
/// waits and runs after it.**
#[test]
fn reload_waits_behind_running_maintenance_or_watcher_poll() {
    for dry_run in [false, true] {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_maintenance_leg(&host, &ops, &name);

        let answer = a_waiting_reload(&host, &name, dry_run);
        ops.maintenance_release.store(true, Ordering::SeqCst);

        assert_eq!(answer_of(&answer), judged(), "dry run: {dry_run}");
        assert_eq!(ops.maintenances.load(Ordering::SeqCst), 1);
        drop((lease, host));
    }

    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let poll = hold_a_poll(&host, &ops);

        let answer = a_waiting_reload(&host, &name, false);
        ops.poll_release.store(true, Ordering::SeqCst);

        assert_eq!(answer_of(&answer), judged());
        poll.join().unwrap();
        drop((lease, host));
    }
}

/// **A reload displaces a scheduled-but-unstarted maintenance leg or reconcile
/// turn, keeping due maintenance for afterward and folding pending facts.**
#[test]
fn reload_displaces_scheduled_maintenance_or_reconcile_turn() {
    // Displaces a scheduled maintenance leg; due pass runs afterward.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let entry = host.shared.entries.get(&name).unwrap();
        {
            let mut state = entry.gate.lock().unwrap();
            state
                .claim
                .schedule(|epoch| Job::Maintenance(name.clone(), epoch));
            state.claim.mark_owing_maintenance();
        }
        arrange_for(&ops.maintenance_due_at, &name);

        assert_eq!(host.reload(&name), judged());
        wait_for_maintenances(&ops, 1);
        drop((entry, lease, host));
    }

    // Displaces a scheduled reconcile turn; fold derives the facts in either mode.
    for dry_run in [false, true] {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let entry = host.shared.entries.get(&name).unwrap();
        {
            let mut state = entry.gate.lock().unwrap();
            state.pending.merge(a_fact());
            state.publish_pending_reconcile();
            state
                .claim
                .schedule(|epoch| Job::Reconcile(name.clone(), epoch));
        }

        let reloaded = if dry_run {
            host.judge_reload(&name)
        } else {
            host.reload(&name)
        };

        assert_eq!(reloaded, judged(), "dry run: {dry_run}");
        assert_eq!(
            *ops.reconciles_at_reload.lock().unwrap(),
            vec![1],
            "dry run: {dry_run}: the candidate was not read over the fold's commit"
        );
        assert!(
            !ops.reconciled_batches.lock().unwrap()[0].is_empty(),
            "dry run: {dry_run}: the fold derived nothing"
        );
        assert_eq!(host.state_without_run(&name), answered(TrustState::Ready));
        assert_eq!(
            ops.reconciles.load(Ordering::SeqCst),
            1,
            "dry run: {dry_run}: the displaced turn ran after the reload"
        );
        drop((entry, lease, host));
    }
}

/// **While a reload waits, neither a maintenance leg nor a reconcile turn hands
/// on to another maintenance leg ahead of the reload.**
#[test]
fn waiting_reload_preempts_follow_on_maintenance_from_maintenance_or_reconcile() {
    // Maintenance leg hands on to waiting reload instead of a second maintenance leg.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_maintenance_leg(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);

        arrange_for(&ops.maintenance_due_at, &name);
        ops.block_reload.store(true, Ordering::SeqCst);
        ops.maintenance_release.store(true, Ordering::SeqCst);
        wait_for_flag("reload_started", &ops.reload_started);
        assert_eq!(
            ops.maintenances.load(Ordering::SeqCst),
            1,
            "a second maintenance leg ran ahead of the waiting reload"
        );

        ops.reload_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&answer), judged());
        wait_for_maintenances(&ops, 2);
        drop((lease, host));
    }

    // Reconcile turn ending with maintenance due hands on to the waiting reload.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_settling_turn(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);
        arrange_for(&ops.maintenance_due_at, &name);

        ops.block_reload.store(true, Ordering::SeqCst);
        end_the_turn_leaving_a_fact(&ops);
        wait_for_flag("reload_started", &ops.reload_started);
        assert_eq!(
            ops.maintenances.load(Ordering::SeqCst),
            0,
            "a maintenance leg ran ahead of the waiting reload"
        );
        assert_eq!(
            ops.reconciles.load(Ordering::SeqCst),
            2,
            "the turn's commit and the fold's"
        );

        ops.reload_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&answer), judged());
        drop((lease, host));
    }
}

/// **A maintenance leg or watcher poll leaving facts hands the claim to a
/// waiting reload, publishes healing at its end, and the reload's fold derives
/// those facts.**
#[test]
fn routine_work_leaving_facts_hands_claim_to_waiting_reload_and_publishes_healing() {
    // Maintenance leg leaving facts gives the claim to the reload and its fold derives them.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_maintenance_leg(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);

        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        ops.maintenance_release.store(true, Ordering::SeqCst);

        assert_eq!(answer_of(&answer), judged());
        assert_eq!(*ops.reconciles_at_reload.lock().unwrap(), vec![1]);
        wait_for_state(&host, &name, TrustState::Ready);
        assert_eq!(ops.reconciles.load(Ordering::SeqCst), 1);
        drop((lease, host));
    }

    // Watcher poll reporting facts gives the claim to the reload and its fold derives them.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let poll = hold_a_poll(&host, &ops);
        let answer = a_waiting_reload(&host, &name, false);

        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        ops.poll_release.store(true, Ordering::SeqCst);

        assert_eq!(answer_of(&answer), judged());
        assert_eq!(*ops.reconciles_at_reload.lock().unwrap(), vec![1]);
        poll.join().unwrap();
        wait_for_state(&host, &name, TrustState::Ready);
        assert_eq!(ops.reconciles.load(Ordering::SeqCst), 1);
        drop((lease, host));
    }

    // Maintenance leg leaving facts publishes healing before the reload's fold runs.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_maintenance_leg(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);

        let fold_drain = polls_of(&ops, &name) + 3;
        ops.block_poll_at.store(fold_drain, Ordering::SeqCst);
        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        ops.maintenance_release.store(true, Ordering::SeqCst);
        wait_for_flag("poll_started", &ops.poll_started);
        assert_eq!(
            host.state_without_run(&name),
            answered(healing()),
            "the leg's end left the vault Ready with a fact pending"
        );

        ops.poll_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&answer), judged());
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }
}

/// **Read damage carried during a reload's wait or fold schedules the rebuild
/// and answers the reload before its candidate is read.**
#[test]
fn read_damage_during_wait_or_fold_schedules_rebuild_and_refuses_reload() {
    // Damage met while waiting behind a watcher poll.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let poll = hold_a_poll(&host, &ops);
        let answer = a_waiting_reload(&host, &name, false);
        let detail = "the store is damaged";
        host.shared
            .entries
            .get(&name)
            .unwrap()
            .gate
            .lock()
            .unwrap()
            .damage_met_under_a_claim = Some(detail.into());

        ops.poll_release.store(true, Ordering::SeqCst);

        assert_eq!(
            answer_of(&answer),
            Err(ReloadRefusal::Unavailable(Demand::State(
                TrustState::untrusted(UntrustedReason::store_damaged_rebuilding(detail))
            )))
        );
        poll.join().unwrap();
        wait_for_state(&host, &name, TrustState::Ready);
        assert_eq!(ops.rebuilds.load(Ordering::SeqCst), 1);
        drop((lease, host));
    }

    // Damage carried while the reload's fold derives, in either mode.
    for dry_run in [false, true] {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_settling_turn(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, dry_run);

        ops.hold_reconciles_from.store(2, Ordering::SeqCst);
        end_the_turn_leaving_a_fact(&ops);
        wait_for_reconciles(&ops, 2, "the fold's commit to begin");
        host.shared
            .entries
            .get(&name)
            .unwrap()
            .gate
            .lock()
            .unwrap()
            .damage_met_under_a_claim = Some("the database disk image is malformed".into());
        ops.later_reconcile_release.store(true, Ordering::SeqCst);

        assert!(answer_of(&answer).is_err(), "dry run: {dry_run}");
        assert!(
            ops.reconciles_at_reload.lock().unwrap().is_empty(),
            "dry run: {dry_run}: the candidate was read over the damage"
        );
        wait_for_state(&host, &name, TrustState::Ready);
        assert_eq!(ops.rebuilds.load(Ordering::SeqCst), 1, "dry run: {dry_run}");
        drop((lease, host));
    }
}

/// **An apply admitted while a reload waits behind a maintenance leg, poll,
/// reconcile turn, handed-on maintenance leg, or handed-on turn always runs
/// after the reload.**
#[test]
fn apply_admitted_while_reload_waits_runs_after_the_reload() {
    // Behind a running maintenance leg.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_maintenance_leg(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");

        ops.block_reload.store(true, Ordering::SeqCst);
        ops.maintenance_release.store(true, Ordering::SeqCst);
        wait_for_flag("reload_started", &ops.reload_started);
        assert!(
            ops.applies_ran.lock().unwrap().is_empty(),
            "the apply ran ahead of the reload waiting before it"
        );

        ops.reload_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&answer), judged());
        pending.wait().expect("the apply applied");
        drop((lease, host));
    }

    // Behind a watcher poll.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let poll = hold_a_poll(&host, &ops);
        let answer = a_waiting_reload(&host, &name, false);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");

        ops.block_reload.store(true, Ordering::SeqCst);
        ops.poll_release.store(true, Ordering::SeqCst);
        wait_for_flag("reload_started", &ops.reload_started);
        assert!(
            ops.applies_ran.lock().unwrap().is_empty(),
            "the apply ran ahead of the reload waiting before it"
        );

        ops.reload_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&answer), judged());
        pending.wait().expect("the apply applied");
        poll.join().unwrap();
        drop((lease, host));
    }

    // Behind a settling reconcile turn.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_settling_turn(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");

        ops.block_reload.store(true, Ordering::SeqCst);
        end_the_turn_leaving_a_fact(&ops);
        wait_for_flag("reload_started", &ops.reload_started);
        assert!(
            ops.applies_ran.lock().unwrap().is_empty(),
            "the apply ran ahead of the reload waiting before it"
        );

        ops.reload_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&answer), judged());
        pending.wait().expect("the apply applied");
        drop((lease, host));
    }

    // Behind a handed-on maintenance leg not yet started.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let entry = host.shared.entries.get(&name).unwrap();
        let handed_on = {
            let mut state = entry.gate.lock().unwrap();
            let job = state
                .claim
                .hand_on(|epoch| Job::Maintenance(name.clone(), epoch));
            state.claim.take_slot(job.epoch());
            job
        };
        let answer = a_waiting_reload(&host, &name, false);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");

        ops.block_reload.store(true, Ordering::SeqCst);
        dispatch_followup(&host.shared, handed_on);
        wait_for_flag("reload_started", &ops.reload_started);
        assert_eq!(ops.maintenances.load(Ordering::SeqCst), 1);
        assert!(
            ops.applies_ran.lock().unwrap().is_empty(),
            "the apply ran ahead of the reload waiting before it"
        );

        ops.reload_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&answer), judged());
        pending.wait().expect("the apply applied");
        drop((entry, lease, host));
    }

    // Behind a handed-on reconcile turn paused at its boundary.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_settling_turn(&host, &ops, &name);

        let next_turn = ops.reconcile_boundaries.load(Ordering::SeqCst) + 1;
        ops.block_reconcile_boundary_at
            .store(next_turn, Ordering::SeqCst);
        end_the_turn_leaving_a_fact(&ops);
        wait_for_flag(
            "reconcile_boundary_started",
            &ops.reconcile_boundary_started,
        );

        let answer = a_waiting_reload(&host, &name, false);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        ops.block_reload.store(true, Ordering::SeqCst);
        ops.reconcile_boundary_release.store(true, Ordering::SeqCst);

        wait_for_flag("reload_started", &ops.reload_started);
        assert!(
            ops.applies_ran.lock().unwrap().is_empty(),
            "the apply ran ahead of the reload waiting before it"
        );
        ops.reload_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&answer), judged());
        pending.wait().expect("the apply applied");
        drop((lease, host));
    }
}

/// **Explicit work (another waiting reload, queued or running apply, or
/// scheduled detach) refuses a reload busy at once with one wire spelling over
/// both `Ready` and settling vaults.**
#[test]
fn explicit_work_refuses_reload_busy_at_once() {
    // Second reload while one waits refuses busy in both modes.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_maintenance_leg(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, true);

        assert_eq!(host.reload(&name), busy());
        assert_eq!(host.judge_reload(&name), busy());
        assert_eq!(
            reload_refused(&host, &reload_params(&name, false)),
            ErrorDetail::reload_busy()
        );

        ops.maintenance_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&answer), judged());
        drop((lease, host));
    }

    // Queued apply refuses reload busy in both modes.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_maintenance_leg(&host, &ops, &name);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");

        assert_eq!(host.reload(&name), busy());
        assert_eq!(host.judge_reload(&name), busy());

        ops.maintenance_release.store(true, Ordering::SeqCst);
        pending.wait().expect("the apply applied");
        drop((lease, host));
    }

    // Running apply and waiting reload over settling vault produce identical busy envelopes.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.block_apply.store(true, Ordering::SeqCst);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");
        wait_for_flag("apply_started", &ops.apply_started);
        let over_ready = host
            .reload(&name)
            .expect_err("a reload ran beside an apply")
            .answer(&name)
            .expect("a live host answers with a code");
        ops.apply_release.store(true, Ordering::SeqCst);
        pending.wait().expect("the apply applied");
        wait_for_state(&host, &name, TrustState::Ready);
        wait_for_a_quiet_entry(&host, &name);

        hold_a_settling_turn(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, true);
        let over_settling = host
            .reload(&name)
            .expect_err("a second reload was admitted")
            .answer(&name)
            .expect("a live host answers with a code");
        let dry_over_settling = host
            .judge_reload(&name)
            .expect_err("a second dry run was admitted")
            .answer(&name)
            .expect("a live host answers with a code");

        assert_eq!(over_ready.detail(), &ErrorDetail::reload_busy());
        assert_eq!(
            over_ready.message(),
            "this vault is already being worked over, so its control files were not read"
        );
        assert_eq!(over_settling, over_ready);
        assert_eq!(dry_over_settling, over_ready);

        ops.reconcile_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&answer), judged());
        drop((lease, host));
    }

    // Scheduled idle detach refuses reload busy at once.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        drop(lease);
        let entry = host.shared.entries.get(&name).unwrap();
        {
            let mut state = entry.gate.lock().unwrap();
            state.detach_due = true;
            assert!(
                schedule_due_detach(&mut state, &name).is_some(),
                "the idle detach was not scheduled"
            );
        }

        assert_eq!(host.reload(&name), busy());
        drop((entry, host));
    }
}

/// **A waiting reload answers `HostStopped` on shutdown, and blocks
/// unregistration as held while still running once routine work finishes.**
#[test]
fn waiting_reload_handles_shutdown_and_blocks_unregistration() {
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_maintenance_leg(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);

        host.shared.shutting_down.store(true, Ordering::SeqCst);
        ops.maintenance_release.store(true, Ordering::SeqCst);

        assert_eq!(answer_of(&answer), Err(ReloadRefusal::HostStopped));
        drop((lease, host));
    }

    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_maintenance_leg(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);

        let refused = host.unregister(&RegistrationTarget::Name(name.clone()), true);
        assert!(
            matches!(refused, Err(RegistrationRefusal::Held(HeldBy::Request))),
            "the unregistration answered {refused:?}"
        );

        ops.maintenance_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&answer), judged());
        drop((lease, host));
    }
}

/// **A reload waiting behind a watcher poll, maintenance leg, or reconcile turn
/// that unwinds is answered with the unwind's reading and does not run.**
#[test]
fn waiting_reload_answers_unwinds_behind_poll_maintenance_or_reconcile() {
    // Poll unwind.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let poll = hold_a_poll(&host, &ops);
        let answer = a_waiting_reload(&host, &name, false);

        *ops.panic_in_poll_at.lock().unwrap() = Some(name.clone());
        ops.poll_release.store(true, Ordering::SeqCst);

        assert_eq!(
            answer_of(&answer),
            Err(ReloadRefusal::Unavailable(Demand::State(unwound(
                POLL_PANIC
            ))))
        );
        poll.join().unwrap();
        drop((lease, host));
    }

    // Maintenance leg unwind.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_maintenance_leg(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);

        ops.panic_in_maintenance.store(true, Ordering::SeqCst);
        ops.maintenance_release.store(true, Ordering::SeqCst);

        assert_eq!(
            answer_of(&answer),
            Err(ReloadRefusal::Unavailable(Demand::State(unwound(
                MAINTENANCE_PANIC
            ))))
        );
        drop((lease, host));
    }

    // Reconcile turn unwind.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_settling_turn(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);

        ops.panic_in_reconcile.store(true, Ordering::SeqCst);
        ops.reconcile_release.store(true, Ordering::SeqCst);

        assert!(answer_of(&answer).is_err());
        assert!(ops.reconciles_at_reload.lock().unwrap().is_empty());
        drop((lease, host));
    }
}

/// **A reload waiting behind routine work that meets an environmental refusal,
/// loses maintainership, or gets superseded by a root park answers with that
/// state and does not run.**
#[test]
fn waiting_reload_answers_routine_work_environmental_loss_or_park() {
    // Poll environmental refusal.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let poll = hold_a_poll(&host, &ops);
        let answer = a_waiting_reload(&host, &name, false);

        ops.block_reload.store(true, Ordering::SeqCst);
        ops.environmental_poll.store(true, Ordering::SeqCst);
        ops.poll_release.store(true, Ordering::SeqCst);

        let answered = answer_of(&answer);
        assert!(
            matches!(
                answered,
                Err(ReloadRefusal::Unavailable(Demand::State(
                    TrustState::Untrusted {
                        reason: UntrustedReason::EnvironmentalRefusal { .. },
                        ..
                    }
                )))
            ),
            "the waiting reload was answered {answered:?}"
        );
        poll.join().unwrap();
        assert!(
            !ops.reload_started.load(Ordering::SeqCst),
            "the reload ran over an entry the poll left untrusted"
        );
        ops.reload_release.store(true, Ordering::SeqCst);
        drop((lease, host));
    }

    // Poll loses maintainership.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let poll = hold_a_poll(&host, &ops);
        let answer = a_waiting_reload(&host, &name, false);

        ops.block_detach.store(true, Ordering::SeqCst);
        ops.lost_poll.store(true, Ordering::SeqCst);
        ops.poll_release.store(true, Ordering::SeqCst);

        assert_eq!(answer_of(&answer).runless(), releasing());
        ops.detach_release.store(true, Ordering::SeqCst);
        poll.join().unwrap();
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }

    // Maintenance leg loses maintainership.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_maintenance_leg(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);

        ops.block_detach.store(true, Ordering::SeqCst);
        ops.lost_maintenance.store(true, Ordering::SeqCst);
        ops.maintenance_release.store(true, Ordering::SeqCst);

        assert_eq!(answer_of(&answer).runless(), releasing());
        ops.detach_release.store(true, Ordering::SeqCst);
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }

    // Root refusal parks entry while poll still holds coverage.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let poll = hold_a_poll(&host, &ops);
        let answer = a_waiting_reload(&host, &name, false);

        refuse_identity_error(&host.shared, &name, "the root cannot be read".into());
        let parked = host
            .shared
            .entries
            .get(&name)
            .unwrap()
            .gate
            .lock()
            .unwrap()
            .published_demand();
        assert_ne!(
            parked,
            Demand::State(TrustState::Ready),
            "no park was raised"
        );

        assert_eq!(answer_of(&answer), Err(ReloadRefusal::Unavailable(parked)));
        ops.poll_release.store(true, Ordering::SeqCst);
        poll.join().unwrap();
        drop((lease, host));
    }
}

/// **Reloads over quiet and settling vaults drain twice, fold pending facts
/// while publishing healing, and publish `Ready` only when the end drain leaves
/// nothing.**
#[test]
fn reload_over_quiet_and_settling_vaults_folds_facts_and_drains_at_end() {
    // Quiet vault: commits nothing, drains twice.
    for dry_run in [false, true] {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let polled = polls_of(&ops, &name);

        let reloaded = if dry_run {
            host.judge_reload(&name)
        } else {
            host.reload(&name)
        };

        assert_eq!(reloaded, judged(), "dry run: {dry_run}");
        assert_eq!(
            ops.reconciles.load(Ordering::SeqCst),
            0,
            "dry run: {dry_run}"
        );
        assert_eq!(
            polls_of(&ops, &name) - polled,
            2,
            "dry run: {dry_run}: the fold's drain and the end's drain"
        );
        assert_eq!(host.state_without_run(&name), answered(TrustState::Ready));
        drop((lease, host));
    }

    // Quiet vault whose fold meets an edit publishes healing while deriving it.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let fold = ops.reconciles.load(Ordering::SeqCst) + 1;
        ops.hold_reconciles_from.store(fold, Ordering::SeqCst);
        ops.facts_on_next_polls.store(1, Ordering::SeqCst);

        let answer = ask_a_reload(&host, &name, false);
        wait_for_reconciles(&ops, fold, "the fold's commit to begin");
        assert_eq!(
            host.state_without_run(&name),
            answered(healing()),
            "Ready while the fold derives an edit"
        );

        ops.later_reconcile_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&answer), judged());
        drop((lease, host));
    }

    // Settling vault: waits for turn, folds what it left, derives nothing twice.
    for dry_run in [false, true] {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_settling_turn(&host, &ops, &name);

        let answer = a_waiting_reload(&host, &name, dry_run);
        end_the_turn_leaving_a_fact(&ops);

        assert_eq!(answer_of(&answer), judged(), "dry run: {dry_run}");
        assert_eq!(
            *ops.reconciles_at_reload.lock().unwrap(),
            vec![2],
            "dry run: {dry_run}: the candidate was not read over the turn and the fold's commit"
        );
        assert!(
            !ops.reconciled_batches.lock().unwrap()[1].is_empty(),
            "dry run: {dry_run}: the fold derived nothing"
        );
        wait_for_state(&host, &name, TrustState::Ready);
        assert_eq!(
            ops.reconciles.load(Ordering::SeqCst),
            2,
            "dry run: {dry_run}"
        );
        drop((lease, host));
    }

    // Settling vault: end drain fact hands on to reconcile instead of publishing Ready.
    for dry_run in [false, true] {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_settling_turn(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, dry_run);

        ops.block_reload.store(true, Ordering::SeqCst);
        end_the_turn_leaving_a_fact(&ops);
        wait_for_flag("reload_started", &ops.reload_started);
        assert_eq!(
            host.state_without_run(&name),
            answered(healing()),
            "dry run: {dry_run}: the fold published Ready over the candidate's reading"
        );

        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        ops.reload_release.store(true, Ordering::SeqCst);

        assert_eq!(answer_of(&answer), judged(), "dry run: {dry_run}");
        assert_eq!(
            ops.facts_on_next_polls.load(Ordering::SeqCst),
            0,
            "dry run: {dry_run}: the end's drain left the fact with the watcher"
        );
        wait_for_reconciles(&ops, 3, "the reconcile the end's drain handed on to");
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }
}

/// **Under edit streams, saturated end drains, queued applies, or chained
/// reloads, the reload answers without stalling or publishing premature `Ready`
/// and hands off cleanly.**
#[test]
fn reload_end_drain_saturation_edit_stream_and_chained_reloads() {
    // Edit stream does not lengthen reload wait; answers while vault settles.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_settling_turn(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);
        arrange_for(&ops.continuous_fact_handoff_for, &name);

        ops.block_reload.store(true, Ordering::SeqCst);
        ops.reconcile_release.store(true, Ordering::SeqCst);
        wait_for_flag("reload_started", &ops.reload_started);
        assert_eq!(
            ops.reconciles.load(Ordering::SeqCst),
            2,
            "the turn's commit and the fold's"
        );
        assert_eq!(host.state_without_run(&name), answered(healing()));

        ops.reload_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&answer), judged());
        assert_ne!(
            host.state_without_run(&name),
            answered(TrustState::Ready),
            "Ready published under an edit stream"
        );
        *ops.continuous_fact_handoff_for.lock().unwrap() = None;
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }

    // Saturated end drain publishes no Ready.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.block_reload.store(true, Ordering::SeqCst);
        let answer = ask_a_reload(&host, &name, false);
        wait_for_flag("reload_started", &ops.reload_started);

        arrange_for(&ops.continuous_handoff_poll_for, &name);
        ops.reload_release.store(true, Ordering::SeqCst);

        assert_eq!(answer_of(&answer), judged());
        let after = host.state_without_run(&name);
        *ops.continuous_handoff_poll_for.lock().unwrap() = None;
        assert_ne!(
            after,
            answered(TrustState::Ready),
            "Ready published over a saturated end drain"
        );
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }

    // End drain leaving facts hands claim to queued apply, whose intake derives them.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_settling_turn(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);
        let pending = host
            .admit_apply(&name, norn_wire::Verb::Apply, a_plan(&name))
            .expect("admitted");

        ops.block_reload.store(true, Ordering::SeqCst);
        end_the_turn_leaving_a_fact(&ops);
        wait_for_flag("reload_started", &ops.reload_started);
        assert!(ops.applies_ran.lock().unwrap().is_empty());

        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        ops.reload_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&answer), judged());
        pending.wait().expect("the apply applied");
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }

    // Second reload over the reconcile handed on by an earlier reload waits and runs.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.block_reload.store(true, Ordering::SeqCst);
        let first = ask_a_reload(&host, &name, false);
        wait_for_flag("reload_started", &ops.reload_started);
        assert_eq!(
            host.reload(&name),
            busy(),
            "a second reload while the first runs"
        );

        let turn = ops.reconciles.load(Ordering::SeqCst) + 1;
        ops.block_reconcile_at.store(turn, Ordering::SeqCst);
        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        ops.reload_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&first), judged());
        wait_for_flag("reconcile_started", &ops.reconcile_started);

        ops.block_reload.store(false, Ordering::SeqCst);
        let second = a_waiting_reload(&host, &name, true);
        ops.reconcile_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&second), judged());
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }
}

/// **Reads meeting a folded change wait for the fold commit, while reads during
/// candidate evaluation answer immediately under healing without draining new
/// watcher facts.**
#[test]
fn reads_during_reload_fold_and_candidate_window() {
    // Read meeting the folded change waits until the fold commits.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_settling_turn(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);

        ops.hold_reconciles_from.store(2, Ordering::SeqCst);
        ops.block_reload.store(true, Ordering::SeqCst);
        end_the_turn_leaving_a_fact(&ops);
        wait_for_reconciles(&ops, 2, "the fold's commit to begin");

        let before = host.read_evidence();
        thread::scope(|scope| {
            let reading = scope.spawn(|| host.begin_read(&name));
            wait_for_settle_waits(&host, before, 1);
            assert!(
                !reading.is_finished(),
                "the read answered before the fold committed the change it met"
            );
            ops.later_reconcile_release.store(true, Ordering::SeqCst);
            let hold = reading
                .join()
                .expect("the read finished")
                .expect("a read that met the folded change was refused");
            assert_eq!(
                hold.reading().published().clone().runless(),
                Demand::State(healing())
            );
        });

        ops.reload_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&answer), judged());
        drop((lease, host));
    }

    // Read during candidate reading after a fold answers at once under healing; end drain takes new edit.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_settling_turn(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);

        ops.block_reload.store(true, Ordering::SeqCst);
        end_the_turn_leaving_a_fact(&ops);
        wait_for_flag("reload_started", &ops.reload_started);
        ops.facts_on_next_polls.store(1, Ordering::SeqCst);

        let hold = host
            .begin_read(&name)
            .expect("a read in the reload leg's gap was refused");
        assert_eq!(
            hold.reading().published().clone().runless(),
            Demand::State(healing())
        );
        assert_eq!(
            ops.facts_on_next_polls.load(Ordering::SeqCst),
            1,
            "the edit was taken in before the read answered"
        );
        drop(hold);

        ops.reload_release.store(true, Ordering::SeqCst);
        assert_eq!(answer_of(&answer), judged());
        assert_eq!(
            ops.facts_on_next_polls.load(Ordering::SeqCst),
            0,
            "the end's drain left the edit with the watcher"
        );
        drop((lease, host));
    }
}

/// **Watcher overflow during the wait, at the fold's drain, or at the end drain
/// withdraws trust, answers the reload with the untrusted state, and runs the
/// rescan.**
#[test]
fn watcher_overflow_during_wait_fold_or_end_drain_withdraws_trust() {
    // Overflow during the wait.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_settling_turn(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);

        ops.handoff_rescan_poll_batches.store(1, Ordering::SeqCst);
        ops.reconcile_release.store(true, Ordering::SeqCst);

        assert_eq!(answer_of(&answer), overflowed());
        assert!(ops.reconciles_at_reload.lock().unwrap().is_empty());
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }

    // Overflow at the fold's drain, in either mode.
    for dry_run in [false, true] {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let poll = hold_a_poll(&host, &ops);
        let answer = a_waiting_reload(&host, &name, dry_run);

        ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        ops.handoff_rescan_poll_batches.store(1, Ordering::SeqCst);
        ops.poll_release.store(true, Ordering::SeqCst);

        assert_eq!(answer_of(&answer), overflowed(), "dry run: {dry_run}");
        assert!(
            ops.reconciles_at_reload.lock().unwrap().is_empty(),
            "dry run: {dry_run}: the candidate was read over an overflow"
        );
        poll.join().unwrap();
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }

    // Overflow at the end drain, in either mode.
    for dry_run in [false, true] {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.block_reload.store(true, Ordering::SeqCst);
        let answer = ask_a_reload(&host, &name, dry_run);
        wait_for_flag("reload_started", &ops.reload_started);

        ops.handoff_rescan_poll_batches.store(1, Ordering::SeqCst);
        ops.reload_release.store(true, Ordering::SeqCst);

        assert_eq!(
            answer_of(&answer),
            Err(ReloadRefusal::Unreported(Demand::State(
                TrustState::untrusted(UntrustedReason::WatcherOverflow)
            ))),
            "dry run: {dry_run}"
        );
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }
}

/// **A candidate failure keeps the fold's derivation and trust, while a fold
/// runtime failure withdraws trust, answers `vault/reload-failed`, and owes
/// recovery.**
#[test]
fn candidate_failure_keeps_trust_while_fold_failure_withdraws_and_owes_recovery() {
    // Candidate parse failure keeps fold derivation and Ready trust.
    for dry_run in [false, true] {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_settling_turn(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, dry_run);

        ops.reload_candidate_unparsable
            .store(true, Ordering::SeqCst);
        end_the_turn_leaving_a_fact(&ops);

        let refused = answer_of(&answer);
        assert!(
            matches!(
                refused,
                Err(ReloadRefusal::Core(ReloadError::SchemaParse(_)))
            ),
            "dry run: {dry_run}: the reload answered {refused:?}"
        );
        assert_eq!(*ops.reconciles_at_reload.lock().unwrap(), vec![2]);
        assert_eq!(
            host.state_without_run(&name),
            answered(TrustState::Ready),
            "dry run: {dry_run}: the candidate's failure withdrew trust"
        );
        assert_eq!(ops.recovers.load(Ordering::SeqCst), 0, "dry run: {dry_run}");
        assert_eq!(
            ops.reconciles.load(Ordering::SeqCst),
            2,
            "dry run: {dry_run}"
        );
        drop((lease, host));
    }

    // Fold runtime failure (environmental or control file) answers reload-failed and owes recovery.
    for control_file in [false, true] {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_settling_turn(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);

        ops.hold_reconciles_from.store(2, Ordering::SeqCst);
        end_the_turn_leaving_a_fact(&ops);
        wait_for_reconciles(&ops, 2, "the fold's commit to begin");
        if control_file {
            ops.control_file_reconcile.store(true, Ordering::SeqCst);
        } else {
            ops.environmental_reconcile.store(true, Ordering::SeqCst);
        }
        ops.later_reconcile_release.store(true, Ordering::SeqCst);

        let refusal = answer_of(&answer).expect_err("the fold's failure was answered as success");
        assert!(
            ops.reconciles_at_reload.lock().unwrap().is_empty(),
            "control file: {control_file}: the candidate was read over the fold's failure"
        );
        let envelope = refusal
            .answer(&name)
            .expect("a live host answers with a code");
        if !control_file {
            assert_eq!(
                envelope.detail(),
                &ErrorDetail::reload_failed(norn_wire::ReloadFailure::environmental("refused"))
            );
        }
        assert_eq!(
            envelope.message(),
            "this vault's reload met a failure while it took in the change the vault held, so \
             its control files were not read",
            "control file: {control_file}"
        );

        {
            let entry = host.shared.entries.get(&name).unwrap();
            let state = entry.gate.lock().unwrap();
            assert!(
                matches!(state.trust, TrustState::Untrusted { .. }),
                "control file: {control_file}: the fold's failure left the trust at {:?}",
                state.trust
            );
            assert!(
                state.recovery_required,
                "control file: {control_file}: the fold's failure owes no recovery"
            );
            assert!(
                state.pending.has_rescans(),
                "control file: {control_file}: nothing rereads the facts the fold took"
            );
        }
        drop(host.demand(&name).unwrap());
        wait_for_state(&host, &name, TrustState::Ready);
        assert_eq!(
            ops.recovers.load(Ordering::SeqCst),
            1,
            "control file: {control_file}"
        );
        drop((lease, host));
    }
}

/// **Every runtime failure of the turn a reload waits for answers the
/// reload**, never busy, its candidate not read: a refusing environment, a
/// terminal watch, a lost or contended maintainership, and damaged derived
/// state.
#[test]
fn every_failure_of_the_turn_a_reload_waits_for_answers_the_reload_with_its_candidate_unread() {
    let failures: [(&str, ArmAFailure); 5] = [
        ("environmental", |ops, _| {
            ops.environmental_reconcile.store(true, Ordering::SeqCst);
        }),
        ("terminal watch", |ops, _| {
            ops.terminal_reconcile.store(true, Ordering::SeqCst);
        }),
        ("lost maintainership", |ops, _| {
            ops.lost_reconcile.store(true, Ordering::SeqCst);
        }),
        ("contended maintainership", |ops, _| {
            ops.contend_reconcile.store(true, Ordering::SeqCst);
        }),
        ("damaged store", |ops, name| {
            arrange_for(&ops.damaged_reconcile_at, name);
        }),
    ];
    for (kind, arm) in failures {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        hold_a_settling_turn(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);

        arm(&ops, &name);
        ops.block_detach.store(true, Ordering::SeqCst);
        ops.reconcile_release.store(true, Ordering::SeqCst);

        let answered = answer_of(&answer);
        assert!(answered.is_err(), "{kind}: the reload ran over the failure");
        assert_ne!(answered, busy(), "{kind}");
        assert!(
            ops.reconciles_at_reload.lock().unwrap().is_empty(),
            "{kind}: the candidate was read"
        );
        ops.detach_release.store(true, Ordering::SeqCst);
        drop((lease, host));
    }
}

/// **A schema-changing reload installs a fresh reader pool on quiet or settling
/// vaults, and hands off end-drain facts with trust unbroken.**
#[test]
fn schema_changing_reload_quiet_settling_and_leaving_facts() {
    // Quiet vault: installs a new pool and answers Ready.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.reload_schema_changed.store(true, Ordering::SeqCst);
        let closed = standing_reader(&host, &name).expect("a ready entry holds a reader");

        assert_eq!(
            host.reload(&name),
            Ok(fake_judgment(ReloadOutcome::SchemaChanged))
        );
        assert_eq!(host.state_without_run(&name), answered(TrustState::Ready));
        let installed = standing_reader(&host, &name).expect("the reload installed a pool");
        assert!(
            !Arc::ptr_eq(&installed, &closed),
            "the reload left the reader its activation closed standing"
        );
        drop((lease, host));
    }

    // Settling vault with empty end drain answers Ready.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.reload_schema_changed.store(true, Ordering::SeqCst);
        hold_a_settling_turn(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);

        end_the_turn_leaving_a_fact(&ops);

        assert_eq!(
            answer_of(&answer),
            Ok(fake_judgment(ReloadOutcome::SchemaChanged))
        );
        assert_eq!(host.state_without_run(&name), answered(TrustState::Ready));
        drop((lease, host));
    }

    // End drain leaving facts installs pool with trust unbroken and hands on to reconcile.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let answer = a_held_schema_activation(&host, &ops, &name);

        let next_turn = end_the_activation_leaving_a_fact(&ops);

        assert_eq!(
            answer_of(&answer),
            Ok(fake_judgment(ReloadOutcome::SchemaChanged)),
            "the reload was not answered as its leg ended"
        );
        wait_for_reconciles(&ops, next_turn, "the reconcile the leg's end handed on to");
        assert_eq!(host.state_without_run(&name), answered(healing()));
        assert!(
            standing_reader(&host, &name).is_some(),
            "the leg ended with no pool installed"
        );
        {
            let entry = host.shared.entries.get(&name).unwrap();
            let state = entry.gate.lock().unwrap();
            assert_eq!(
                state.read_stance(),
                ReadStance::Settle,
                "installing the pool over the store the entry kept broke trust"
            );
        }
        ops.later_reconcile_release.store(true, Ordering::SeqCst);
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }
}

/// **Reads arriving before a schema activation, during it, or after an unwound
/// activation settle against the exact installed pool and intake turn.**
#[test]
fn reads_across_schema_activation_and_unwound_activation() {
    // Read meeting the change before activation answers from the newly installed pool.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault_settling_within(&ops, LONG_SETTLE);
        ops.reload_schema_changed.store(true, Ordering::SeqCst);
        hold_a_settling_turn(&host, &ops, &name);
        let entry = host.shared.entries.get(&name).unwrap();
        let (paused, pause) = mpsc::channel();
        let (resume, resumed) = mpsc::channel::<()>();
        entry.gate.when_a_read_lets_go(move || {
            paused.send(()).expect("the case waits for the pause");
            resumed.recv().expect("the case resumes the read");
        });

        let before = host.read_evidence();
        thread::scope(|scope| {
            let reading = scope.spawn(|| host.begin_read(&name));
            pause
                .recv()
                .expect("the read paused after letting the gate go");
            let answer = a_waiting_reload(&host, &name, false);
            ops.block_schema_reload.store(true, Ordering::SeqCst);
            ops.reconcile_release.store(true, Ordering::SeqCst);
            wait_for_flag("reload_started", &ops.reload_started);
            resume.send(()).expect("the read is paused");
            assert!(
                !settle_waits_or_an_answer(&host, before, 2, &reading),
                "a read answered while the activation held the entry with no reader"
            );

            let next_turn = end_the_activation_leaving_a_fact(&ops);
            assert_eq!(
                answer_of(&answer),
                Ok(fake_judgment(ReloadOutcome::SchemaChanged))
            );
            wait_until(
                "the read to answer as the leg installs the pool",
                lifecycle_wait_budget(),
                || {
                    if reading.is_finished() {
                        Observed::Met(())
                    } else {
                        Observed::pending("the read is still waiting")
                    }
                },
            )
            .unwrap_or_else(|failure| panic!("{failure}"));
            let hold = reading
                .join()
                .expect("the read finished")
                .expect("a read the activation derived was refused");
            assert_eq!(
                hold.reading().published().clone().runless(),
                Demand::State(healing())
            );
            let installed = standing_reader(&host, &name).expect("the leg installed a pool");
            assert!(
                Arc::ptr_eq(&hold.reader, &installed),
                "the read answered from a handle other than the one the leg installed"
            );
            wait_for_reconciles(&ops, next_turn, "the reconcile the leg's end handed on to");
            drop(hold);
            ops.later_reconcile_release.store(true, Ordering::SeqCst);
        });
        wait_for_state(&host, &name, TrustState::Ready);
        drop((entry, lease, host));
    }

    // Read meeting the activation waits for the next intake deriving end-drain facts.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        let answer = a_held_schema_activation(&host, &ops, &name);

        let before = host.read_evidence();
        thread::scope(|scope| {
            let reading = scope.spawn(|| host.begin_read(&name));
            wait_for_settle_waits(&host, before, 1);

            let next_turn = end_the_activation_leaving_a_fact(&ops);
            assert_eq!(
                answer_of(&answer),
                Ok(fake_judgment(ReloadOutcome::SchemaChanged))
            );
            wait_for_reconciles(&ops, next_turn, "the reconcile the leg's end handed on to");
            assert!(
                !settle_waits_or_an_answer(&host, before, 2, &reading),
                "a read that met the activation answered without the end drain's facts"
            );

            arrange_for(&ops.continuous_fact_handoff_for, &name);
            ops.block_reconcile_at
                .store(next_turn + 1, Ordering::SeqCst);
            ops.later_reconcile_release.store(true, Ordering::SeqCst);
            let hold = reading
                .join()
                .expect("the read finished")
                .expect("a read whose facts were derived was refused");
            assert_eq!(
                &hold.reading().published().clone().runless(),
                &Demand::State(healing()),
                "the read waited past the intake that derived its facts"
            );
            drop(hold);
            *ops.continuous_fact_handoff_for.lock().unwrap() = None;
            ops.reconcile_release.store(true, Ordering::SeqCst);
        });
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }

    // Unwound schema activation leaves no stale wait for subsequent settling reads.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.reload_schema_changed.store(true, Ordering::SeqCst);
        ops.panic_in_schema_reload.store(true, Ordering::SeqCst);
        assert_eq!(
            host.reload(&name),
            Err(ReloadRefusal::Unreported(Demand::State(unwound(
                SCHEMA_RELOAD_PANIC
            ))))
        );
        ops.panic_in_schema_reload.store(false, Ordering::SeqCst);
        drop(host.demand(&name).unwrap());
        wait_for_state(&host, &name, TrustState::Ready);
        wait_for_a_quiet_entry(&host, &name);
        {
            let entry = host.shared.entries.get(&name).unwrap();
            let state = entry.gate.lock().unwrap();
            assert!(
                state.reload_replacing_at.is_some(),
                "the unwound activation left no record, so this case no longer reaches \
                 the state it guards"
            );
        }

        hold_a_settling_turn(&host, &ops, &name);
        let held_turn = ops.reconciles.load(Ordering::SeqCst);
        let before = host.read_evidence();
        thread::scope(|scope| {
            let reading = scope.spawn(|| host.begin_read(&name));
            wait_for_settle_waits(&host, before, 1);

            arrange_for(&ops.continuous_fact_handoff_for, &name);
            ops.hold_reconciles_from
                .store(held_turn + 1, Ordering::SeqCst);
            ops.reconcile_release.store(true, Ordering::SeqCst);
            let hold = reading
                .join()
                .expect("the read finished")
                .expect("a read whose edit was derived was refused");
            assert_eq!(
                &hold.reading().published().clone().runless(),
                &Demand::State(healing()),
                "the read waited past the turn that derived its edit"
            );
            drop(hold);
            *ops.continuous_fact_handoff_for.lock().unwrap() = None;
            ops.later_reconcile_release.store(true, Ordering::SeqCst);
        });
        wait_for_state(&host, &name, TrustState::Ready);
        drop((lease, host));
    }
}

/// **A refused schema pin keeps the vault serving under its prior schema with
/// trust unbroken and wakes reads waiting on the activation.**
#[test]
fn refused_schema_pin_preserves_serving_and_wakes_waiting_reads() {
    // Refused pin remints reader, keeps Ready + unbroken trust, retains error, no recovery.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.reload_schema_changed.store(true, Ordering::SeqCst);
        ops.reload_schema_apply_failure
            .store(true, Ordering::SeqCst);
        let closed = standing_reader(&host, &name).expect("a ready entry holds a reader");

        assert_eq!(host.reload(&name), a_refused_pin());

        assert_eq!(host.state_without_run(&name), answered(TrustState::Ready));
        let minted = standing_reader(&host, &name).expect("the refused activation left no reader");
        assert!(
            !Arc::ptr_eq(&minted, &closed),
            "the activation never closed the reader, so this case no longer reaches the refusal \
             it guards"
        );
        let hold = host
            .begin_read(&name)
            .expect("a read over the refused activation was refused");
        assert_eq!(
            &hold.reading().published().clone().runless(),
            &Demand::State(TrustState::Ready)
        );
        drop(hold);
        {
            let entry = host.shared.entries.get(&name).unwrap();
            let state = entry.gate.lock().unwrap();
            assert!(
                state.trust_unbroken_since_ready,
                "the refused pin broke trust"
            );
            assert!(!state.owes_a_rung(), "the refused pin owes a rung");
            assert_eq!(
                state.last_reload_error,
                Some(ReloadError::SchemaApply(
                    "the candidate could not be pinned".into()
                )),
                "the refusal was not retained"
            );
        }
        assert_eq!(ops.recovers.load(Ordering::SeqCst), 0);
        drop((lease, host));
    }

    // Read waiting on an activation whose pin is refused answers Ready as the leg ends.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault_settling_within(&ops, LONG_SETTLE);
        ops.reload_schema_apply_failure
            .store(true, Ordering::SeqCst);
        let answer = a_held_schema_activation(&host, &ops, &name);

        let before = host.read_evidence();
        thread::scope(|scope| {
            let reading = scope.spawn(|| host.begin_read(&name));
            wait_for_settle_waits(&host, before, 1);
            ops.reload_release.store(true, Ordering::SeqCst);
            let hold = reading
                .join()
                .expect("the read finished")
                .expect("a read meeting the refused activation was refused");
            assert_eq!(
                &hold.reading().published().clone().runless(),
                &Demand::State(TrustState::Ready)
            );
        });
        assert_eq!(answer_of(&answer), a_refused_pin());
        assert_eq!(ops.recovers.load(Ordering::SeqCst), 0);
        drop((lease, host));
    }
}

/// **A refused schema pin over a settling vault keeps it settling with trust
/// unbroken, while damage met at its end drain owes a rebuild.**
#[test]
fn refused_schema_pin_over_settling_vault_and_damaged_end_drain() {
    // Settling vault keeps fold derivation and settles end-drain facts with trust unbroken.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.reload_schema_changed.store(true, Ordering::SeqCst);
        ops.reload_schema_apply_failure
            .store(true, Ordering::SeqCst);
        hold_a_settling_turn(&host, &ops, &name);
        let answer = a_waiting_reload(&host, &name, false);
        let next_turn = ops.reconciles.load(Ordering::SeqCst) + 2;
        ops.hold_reconciles_from.store(next_turn, Ordering::SeqCst);
        ops.once_the_candidate_is_read(|ops| {
            ops.facts_on_next_polls.store(1, Ordering::SeqCst);
        });

        end_the_turn_leaving_a_fact(&ops);

        assert_eq!(answer_of(&answer), a_refused_pin());
        wait_for_reconciles(&ops, next_turn, "the reconcile the leg's end handed on to");
        {
            let entry = host.shared.entries.get(&name).unwrap();
            let state = entry.gate.lock().unwrap();
            assert_eq!(
                state.trust.clone().runless(),
                healing(),
                "the refused pin left the vault there"
            );
            assert_eq!(
                state.read_stance(),
                ReadStance::Settle,
                "the refused pin broke trust"
            );
            assert!(!state.owes_a_rung(), "the refused pin owes a rung");
        }
        ops.later_reconcile_release.store(true, Ordering::SeqCst);
        wait_for_state(&host, &name, TrustState::Ready);
        assert_eq!(ops.recovers.load(Ordering::SeqCst), 0);
        drop((lease, host));
    }

    // Damage at the end drain after a refused pin answers with StoreDamaged and rebuilds.
    {
        let ops = Arc::new(FakeOps::default());
        let (host, name, lease) = a_ready_vault(&ops);
        ops.reload_schema_changed.store(true, Ordering::SeqCst);
        ops.reload_schema_apply_failure
            .store(true, Ordering::SeqCst);
        ops.block_rebuild.store(true, Ordering::SeqCst);
        let damaged = name.clone();
        ops.once_the_candidate_is_read(move |ops| {
            arrange_for(&ops.damaged_poll_at, &damaged);
        });

        let answer = host.reload(&name);
        let state = host.state_without_run(&name);
        ops.rebuild_release.store(true, Ordering::SeqCst);
        assert_eq!(
            answer,
            Err(ReloadRefusal::Runtime(JobFailure::StoreDamaged(
                "the watcher cursor points into a truncated page".into()
            )))
        );
        assert_eq!(
            state,
            answered(TrustState::untrusted(
                UntrustedReason::store_damaged_rebuilding(
                    "the watcher cursor points into a truncated page"
                )
            ))
        );
        wait_for_one_rebuild_to_ready(&host, &name, &ops);
        assert_eq!(ops.recovers.load(Ordering::SeqCst), 0);
        drop((lease, host));
    }
}
