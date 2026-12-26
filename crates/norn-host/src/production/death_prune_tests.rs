use super::*;
use crate::lifecycle::MaintenanceTurn;
use crate::semantic::SemanticEngines;
use norn_store::ReadThrough;
use norn_wire::Freshness;

use super::super::death_prune::{DEATH_PRUNE_PERIOD, admitted};

/// The production ops over the fixture's directories, composing the semantic
/// engines, with the death prune's clock running at `period` where one is
/// given.
fn engines_and_ops(
    f: &Fixture,
    period: Option<Duration>,
) -> (Arc<SemanticEngines>, ProductionEntryOps) {
    let dirs = ConfigDirs::new(f.root.join("config"), f.root.join("data")).unwrap();
    let engines = SemanticEngines::new(dirs.clone());
    let mut policy = ProductionPolicy::new(64, 2).unwrap();
    if let Some(period) = period {
        policy.death_prune_period = period;
    }
    let ops = ProductionEntryOps::new(dirs, policy).with_semantic(Arc::clone(&engines));
    (engines, ops)
}

/// Attach the fixture's vault through `ops`, with its watcher taken out so
/// the case's own reconciles are the only ones that run. What the watcher had
/// reported by then goes too: on macOS that can be the fixture's own writes,
/// which the attach has read, and a leg makes way for a change that waits.
fn attach(f: &Fixture, ops: &ProductionEntryOps) -> ProductionAttachment {
    let mut attachment = ops
        .attach(&f.registration(), &ProgressReporter::disconnected())
        .expect("an attach");
    attachment.subscription.take();
    attachment.heal_observed = norn_fs::Batch::default();
    attachment
}

/// Write `documents` into the fixture's vault, each `path` holding `body`.
fn write(f: &Fixture, documents: &[(&str, &str)]) {
    for (path, body) in documents {
        let at = f.vault().join(path);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, body).unwrap();
    }
}

/// Remove `paths` from the fixture's vault.
fn remove(f: &Fixture, paths: &[&str]) {
    for path in paths {
        fs::remove_file(f.vault().join(path)).unwrap();
    }
}

/// Reconcile `paths` as the watcher would have reported them: a leg that may
/// commit lane-1 work.
fn reconcile(
    f: &Fixture,
    ops: &ProductionEntryOps,
    name: &VaultName,
    attachment: &mut ProductionAttachment,
    paths: &[&str],
) {
    let normalizer = norn_fs::PathNormalizer::detect(&f.vault()).unwrap();
    let mut batch = norn_fs::Batch::default();
    for path in paths {
        batch.merge(norn_fs::Batch::vault_change(
            normalizer.normalize(Path::new(path)).unwrap(),
        ));
    }
    ops.reconcile(
        name,
        attachment,
        ReconcileWork { batch },
        &ProgressReporter::disconnected(),
    )
    .expect("the scoped increment");
}

/// Run one quiet maintenance leg over `attachment` under a budget no unit
/// here reaches.
fn leg(ops: &ProductionEntryOps, name: &VaultName, attachment: &mut ProductionAttachment) {
    ops.maintain_quiet(
        name,
        attachment,
        true,
        &mut MaintenanceTurn::new(Duration::from_secs(60)),
        &ProgressReporter::disconnected(),
    )
    .expect("a maintenance leg");
}

/// Bring the death prune's clock due now.
fn come_due(attachment: &mut ProductionAttachment) {
    attachment.death_prune.due = Instant::now() - Duration::from_millis(1);
}

/// The deadline the death prune's clock contributes.
fn prune_deadline(
    ops: &ProductionEntryOps,
    name: &VaultName,
    attachment: &ProductionAttachment,
) -> Option<Instant> {
    attachment
        .death_prune
        .deadline(&attachment.store, || ops.read_through(name, attachment))
}

/// The freshness an engine status reports, where it reports one.
fn freshness_of(engine: &norn_wire::EngineStatus) -> Option<Freshness> {
    match engine {
        norn_wire::EngineStatus::On { freshness, .. } => *freshness,
        _ => None,
    }
}

/// Every death the store holds, by path.
fn deaths(attachment: &mut ProductionAttachment) -> Vec<String> {
    attachment
        .store
        .begin_request()
        .stored_tombstones_after(None, norn_store::MAX_PAGE)
        .expect("the deaths")
        .into_iter()
        .map(|death| death.path.as_str().to_string())
        .collect()
}

/// The store's death floor.
fn floor(attachment: &mut ProductionAttachment) -> Option<i64> {
    attachment
        .store
        .begin_request()
        .death_floor()
        .expect("the floor")
}

/// The deaths move-following returns for the wikilink `[[target]]` held at
/// `holder`, read through the routine repair reads through.
fn followed(attachment: &ProductionAttachment, holder: &str, target: &str) -> Vec<String> {
    let snapshot = Arc::new(attachment.store.open_reader().reader.expect("a reader"))
        .try_take()
        .expect("an idle reader")
        .establish()
        .expect("a snapshot");
    snapshot
        .followed_tombstones(
            norn_wire::LinkFamily::Wikilink,
            None,
            target,
            &DocumentPath::new(holder).unwrap(),
        )
        .expect("the move-following reads")
        .into_iter()
        .map(|death| death.path.as_str().to_string())
        .collect()
}

/// Run the background units `name`'s engine owes until it owes none, as the
/// lane would, after publishing its delivery beside the store.
fn settle(engines: &SemanticEngines, name: &VaultName, attachment: &mut ProductionAttachment) {
    let reading = attachment
        .store
        .begin_request()
        .store_reading()
        .expect("the store reading");
    engines.publish_delivery(name, Some(&reading), Some(attachment.store.feed_source()));
    for _ in 0..256 {
        if engines.unit(name) != (crate::BackgroundUnit::Ran { owed: true }) {
            return;
        }
    }
    panic!("the owed units never settle");
}

/// **Clock gating, unobserved pruning, and build/link-health deferral.**
///
/// 1. The clock comes due one period after attach and owes a pass only on new
///    work (death, broken finding filed/discarded); quiet edits owe nothing.
/// 2. With no reader of the death feed (no engine composed or unconfigured),
///    deletions are pruned at the next due pass, the floor rises, and no engine
///    is woken.
/// 3. No unit runs during a from-zero build or while link health is deferred.
#[test]
fn death_prune_clock_gating_unobserved_pruning_and_build_deferral() {
    // 1. Clock comes due a period after attach and runs only on new work.
    {
        let f = Fixture::new("death-prune-clock");
        write(
            &f,
            &[
                ("docs/a.md", "alpha\n"),
                ("docs/b.md", "beta\n"),
                ("docs/h.md", "plain\n"),
            ],
        );
        let (ops, name) = f.ops(64);
        let before = Instant::now();
        let mut attachment = attach(&f, &ops);
        let after = Instant::now();

        let first = prune_deadline(&ops, &name, &attachment).expect("the first pass is owed");
        assert!(
            first >= before + DEATH_PRUNE_PERIOD && first <= after + DEATH_PRUNE_PERIOD,
            "the clock starts one period after attach"
        );
        assert!(
            ops.maintenance_deadline(&attachment)
                .is_some_and(|deadline| deadline <= first)
        );
        leg(&ops, &name, &mut attachment);
        assert_eq!(ops.death_prune_reading(), crate::DeathPruneReading::default());

        come_due(&mut attachment);
        assert!(crate::lifecycle::maintenance_due(&ops, &name, &attachment));
        leg(&ops, &name, &mut attachment);
        let reading = ops.death_prune_reading();
        assert_eq!(
            (reading.due_checks, reading.passes_begun, reading.passes_finished),
            (1, 1, 1),
            "one leg runs the first pass whole"
        );
        assert_eq!(prune_deadline(&ops, &name, &attachment), None, "no new work");
        assert!(!crate::lifecycle::maintenance_due(&ops, &name, &attachment));

        come_due(&mut attachment);
        let checked = Instant::now();
        leg(&ops, &name, &mut attachment);
        let reading = ops.death_prune_reading();
        assert_eq!((reading.due_checks, reading.passes_begun), (2, 1));
        assert!(
            attachment.death_prune.due >= checked + DEATH_PRUNE_PERIOD,
            "a due clock that finds nothing moves a period on"
        );

        write(&f, &[("docs/a.md", "alpha, edited\n")]);
        reconcile(&f, &ops, &name, &mut attachment, &["docs/a.md"]);
        assert!(
            prune_deadline(&ops, &name, &attachment).is_some(),
            "a leg that may have committed brings the clock back"
        );
        come_due(&mut attachment);
        leg(&ops, &name, &mut attachment);
        let reading = ops.death_prune_reading();
        assert_eq!(
            (reading.due_checks, reading.passes_begun),
            (3, 1),
            "an edit that records no death and moves no broken finding owes nothing"
        );
        assert_eq!(prune_deadline(&ops, &name, &attachment), None);

        remove(&f, &["docs/b.md"]);
        reconcile(&f, &ops, &name, &mut attachment, &["docs/b.md"]);
        assert_eq!(deaths(&mut attachment), ["docs/b.md"]);
        come_due(&mut attachment);
        leg(&ops, &name, &mut attachment);
        assert_eq!(ops.death_prune_reading().passes_finished, 2, "a death owes a pass");
        assert!(deaths(&mut attachment).is_empty());

        write(&f, &[("docs/h.md", "[[nowhere]]\n")]);
        reconcile(&f, &ops, &name, &mut attachment, &["docs/h.md"]);
        come_due(&mut attachment);
        leg(&ops, &name, &mut attachment);
        assert_eq!(
            ops.death_prune_reading().passes_finished,
            3,
            "a broken finding filed owes a pass"
        );

        write(&f, &[("docs/h.md", "plain again\n")]);
        reconcile(&f, &ops, &name, &mut attachment, &["docs/h.md"]);
        come_due(&mut attachment);
        leg(&ops, &name, &mut attachment);
        assert_eq!(
            ops.death_prune_reading().passes_finished,
            4,
            "a broken finding discarded owes a pass"
        );
        ops.detach(&name, attachment);
    }

    // 2. Deletions with no active reader (composed or uncomposed) are pruned
    // at the next due pass with no engine wakes.
    for composed in [false, true] {
        let f = Fixture::new(&format!("death-prune-no-engine-{composed}"));
        write(
            &f,
            &[
                ("docs/a.md", "alpha\n"),
                ("docs/b.md", "beta\n"),
                ("docs/c.md", "gamma\n"),
            ],
        );
        let (ops, name) = if composed {
            (engines_and_ops(&f, None).1, f.registration().name)
        } else {
            f.ops(64)
        };
        let mut attachment = attach(&f, &ops);
        assert_eq!(ops.read_through(&name, &attachment), None, "composed: {composed}");
        remove(&f, &["docs/a.md", "docs/b.md"]);
        reconcile(&f, &ops, &name, &mut attachment, &["docs/a.md", "docs/b.md"]);
        assert_eq!(deaths(&mut attachment), ["docs/a.md", "docs/b.md"]);
        assert_eq!(floor(&mut attachment), None);
        let died_at = attachment
            .store
            .begin_request()
            .death_prune_marks()
            .unwrap()
            .newest_death
            .expect("the deaths' generation");

        come_due(&mut attachment);
        leg(&ops, &name, &mut attachment);
        assert!(deaths(&mut attachment).is_empty(), "composed: {composed}");
        assert_eq!(floor(&mut attachment), Some(died_at));
        let reading = ops.death_prune_reading();
        assert_eq!(reading.work.deaths_removed, 2);
        assert_eq!(reading.floor_raises, 1);
        assert_eq!(reading.engine_wakes, 0);
        ops.detach(&name, attachment);
    }

    // 3. No unit runs during a from-zero build or while link health loads.
    {
        let f = Fixture::new("death-prune-building");
        write(&f, &[("docs/a.md", "alpha\n")]);
        let (ops, name) = f.ops(64);
        let mut attachment = attach(&f, &ops);
        assert!(admitted(&attachment.store));
        let mut building = Store::open(
            f.root.join("building.sqlite3"),
            attachment.store.path_order(),
            crate::DERIVATION_VERSION,
        )
        .expect("a store from zero");
        building.defer_link_health().expect("deferring link health");
        for step in ["link health deferred", "steps begun"] {
            if step == "steps begun" {
                building.begin_steps().expect("beginning a from-zero build");
            }
            std::mem::swap(&mut attachment.store, &mut building);
            assert!(!admitted(&attachment.store), "{step}");
            come_due(&mut attachment);
            assert_eq!(prune_deadline(&ops, &name, &attachment), None, "{step}");
            leg(&ops, &name, &mut attachment);
            assert_eq!(
                ops.death_prune_reading(),
                crate::DeathPruneReading::default(),
                "{step}"
            );
            std::mem::swap(&mut attachment.store, &mut building);
        }
        leg(&ops, &name, &mut attachment);
        assert_eq!(
            ops.death_prune_reading().passes_finished,
            1,
            "the admitted store's pass runs"
        );
        ops.detach(&name, attachment);
    }
}

/// **Broken-link retention and scale-invariant pass cost.**
///
/// 1. Currently broken links keep their target deaths so move-following
///    answers identically before and after a pass, while unrelated deaths go.
/// 2. Pass work follows the deaths examined and broken links marked, not the
///    vault's document count.
#[test]
fn death_prune_preserves_broken_link_deaths_and_scales_with_work() {
    {
        let f = Fixture::new("death-prune-broken");
        write(
            &f,
            &[
                ("a/moved.md", "one\n"),
                ("b/moved.md", "two\n"),
                ("c/old.md", "three\n"),
                ("d/unrelated.md", "four\n"),
                ("h.md", "[[moved]] [[old]]\n"),
            ],
        );
        let (ops, name) = f.ops(64);
        let mut attachment = attach(&f, &ops);
        let dying = ["a/moved.md", "b/moved.md", "c/old.md", "d/unrelated.md"];
        remove(&f, &dying);
        reconcile(&f, &ops, &name, &mut attachment, &dying);
        let before = (
            followed(&attachment, "h.md", "moved"),
            followed(&attachment, "h.md", "old"),
        );
        assert_eq!(before.0, ["a/moved.md", "b/moved.md"]);
        assert_eq!(before.1, ["c/old.md"]);

        come_due(&mut attachment);
        leg(&ops, &name, &mut attachment);
        assert_eq!(
            deaths(&mut attachment),
            ["a/moved.md", "b/moved.md", "c/old.md"]
        );
        assert_eq!(
            (
                followed(&attachment, "h.md", "moved"),
                followed(&attachment, "h.md", "old"),
            ),
            before
        );
        let reading = ops.death_prune_reading();
        assert_eq!(reading.work.broken_links_marked, 2);
        assert_eq!(reading.work.deaths_kept_by_link, 3);
        assert_eq!(reading.work.deaths_removed, 1);
        ops.detach(&name, attachment);
    }

    let pass_at = |documents: usize| {
        let f = Fixture::new(&format!("death-prune-cost-{documents}"));
        for index in 0..documents {
            write(&f, &[(&format!("docs/{index:05}.md"), "body\n")]);
        }
        for index in 0..5 {
            write(
                &f,
                &[(&format!("holders/{index}.md"), &format!("[[gone-{index}]]\n"))],
            );
        }
        let (ops, name) = f.ops(64);
        let mut attachment = attach(&f, &ops);
        let dying: Vec<String> = (0..20).map(|index| format!("docs/{index:05}.md")).collect();
        let dying: Vec<&str> = dying.iter().map(String::as_str).collect();
        remove(&f, &dying);
        reconcile(&f, &ops, &name, &mut attachment, &dying);
        come_due(&mut attachment);
        leg(&ops, &name, &mut attachment);
        let reading = ops.death_prune_reading();
        assert_eq!(reading.passes_finished, 1);
        ops.detach(&name, attachment);
        reading.work
    };
    let small = pass_at(100);
    let large = pass_at(500);
    for work in [&small, &large] {
        assert_eq!(work.live_documents, None);
        assert_eq!(work.deaths_walked, 0);
    }
    let examined = |work: &norn_store::DeathPruneWork| {
        (
            work.rows_read,
            work.findings_marked,
            work.broken_links_marked,
            work.followed_reads,
            work.deaths_walked,
            work.deaths_examined,
            work.deaths_removed,
            work.kept_rows_cleared,
        )
    };
    assert_eq!(examined(&small), examined(&large));
    assert_eq!(small.broken_links_marked, 5);
    assert_eq!(small.deaths_examined, 20);
    assert_eq!(small.deaths_removed, 20);
}

/// A host over the fixture with the death prune's clock at `period`, polling
/// its watcher often, demanded and `Ready`.
fn host_over(
    f: &Fixture,
    ops: ProductionEntryOps,
) -> (
    crate::Host<ProductionEntryOps>,
    VaultName,
    crate::DemandLease<ProductionEntryOps>,
) {
    let registration = f.registration();
    let name = registration.name.clone();
    let host = crate::Host::new(
        crate::RegistryRead::from_entries([registration]),
        ops,
        crate::LifecyclePolicy {
            idle_after: Duration::from_secs(60),
            worker_slots: 1,
            watch_poll_interval: Duration::from_millis(5),
            read_settle_bound: crate::READ_SETTLE_BOUND,
            background_threads: crate::BACKGROUND_THREADS,
            background_turn_budget: crate::BACKGROUND_TURN_BUDGET,
        },
    )
    .unwrap();
    norn_fs::watch::settle_prior_changes(f.root.root(), lifecycle_budget().work()).unwrap();
    let lease = host.demand(&name).unwrap();
    wait_state(&host, &name, norn_wire::TrustState::Ready);
    (host, name, lease)
}

/// Wait until `name`'s status reports an engine `wanted` accepts.
fn wait_for_engine(
    host: &crate::Host<ProductionEntryOps>,
    name: &VaultName,
    wanted: impl Fn(&norn_wire::EngineStatus) -> bool,
) -> norn_wire::EngineStatus {
    wait_until("the engine a status reports", lifecycle_budget(), || {
        let engine = super::status::status_of(host, name).engine;
        if wanted(&engine) {
            Observed::Met(engine)
        } else {
            Observed::Pending(format!("the engine reports {engine:?}"))
        }
    })
    .unwrap_or_else(|failure| panic!("{failure}"))
}

/// **Lane-2 unread-death bound, floor raise, rescan status, and host wakeup.**
///
/// 1. Direct attachment: four of six documents die past an engine that has not
///    read them; the pass keeps the newest two, raises the floor past what it
///    read, wakes it, owes nothing while stalled, and removes the kept deaths
///    once it catches up.
/// 2. Running host: a floor raise past a held engine surfaces `Rescanning` in
///    status and wakes the engine once released.
#[test]
fn death_prune_engine_bound_and_host_status_rescan_wakeup() {
    // 1. Direct bound & catch-up lifecycle.
    {
        let f = Fixture::new("death-prune-behind");
        write(&f, &[(".norn/config.toml", "[engine.semantic]\n")]);
        let documents: Vec<String> = (0..6).map(|index| format!("docs/n{index}.md")).collect();
        for document in &documents {
            write(&f, &[(document, &format!("note {document}\n"))]);
        }
        let (engines, ops) = engines_and_ops(&f, None);
        let name = f.registration().name;
        let mut attachment = attach(&f, &ops);
        settle(&engines, &name, &mut attachment);
        let read = ops
            .read_through(&name, &attachment)
            .expect("a configured engine is a reader");
        assert!(matches!(read, ReadThrough::Through(_)), "{read:?}");
        come_due(&mut attachment);
        leg(&ops, &name, &mut attachment);

        let dying: Vec<&str> = documents[..4].iter().map(String::as_str).collect();
        remove(&f, &dying);
        reconcile(&f, &ops, &name, &mut attachment, &dying);
        assert_eq!(deaths(&mut attachment).len(), 4);
        assert!(engines.owes_work(&name), "the deletions owe the engine its drain");
        let behind = ops.read_through(&name, &attachment);
        assert_eq!(behind, Some(read), "the engine has not run since");

        come_due(&mut attachment);
        leg(&ops, &name, &mut attachment);
        let standing = attachment
            .store
            .begin_request()
            .stored_tombstones_after(None, norn_store::MAX_PAGE)
            .unwrap();
        assert_eq!(standing.len(), 2, "one unread death per live document stands");
        let raised = floor(&mut attachment).expect("the bound evicted the oldest deaths");
        assert!(standing.iter().all(|death| death.generation >= raised));
        let ReadThrough::Through(read_generation) = read else {
            unreachable!()
        };
        assert!(raised > read_generation, "the floor passed what the engine had read");
        let reading = ops.death_prune_reading();
        assert_eq!((reading.floor_raises, reading.engine_wakes), (1, 1));
        assert_eq!(reading.work.deaths_kept_for_lane_two, 2);

        let store_reading = attachment.store.begin_request().store_reading().unwrap();
        assert_eq!(store_reading.death_floor(), Some(raised));
        assert_eq!(
            freshness_of(&crate::semantic::engine_status(
                engines.status(&name),
                Some(&store_reading)
            )),
            Some(Freshness::rescanning()),
            "an engine below the floor reads as rescanning"
        );

        assert_eq!(
            prune_deadline(&ops, &name, &attachment),
            None,
            "a stalled engine makes no pass due"
        );
        come_due(&mut attachment);
        leg(&ops, &name, &mut attachment);
        assert_eq!(ops.death_prune_reading().passes_begun, reading.passes_begun);

        settle(&engines, &name, &mut attachment);
        let caught_up = attachment.store.begin_request().store_reading().unwrap();
        assert_eq!(
            freshness_of(&crate::semantic::engine_status(
                engines.status(&name),
                Some(&caught_up)
            )),
            Some(Freshness::trailing(0)),
            "an engine that reconciled through the floor reads its lag again"
        );
        assert!(
            prune_deadline(&ops, &name, &attachment).is_some(),
            "lane 2 read past what the last pass kept for it"
        );
        come_due(&mut attachment);
        leg(&ops, &name, &mut attachment);
        assert!(deaths(&mut attachment).is_empty());
        let after = ops.death_prune_reading();
        assert_eq!(after.passes_begun, reading.passes_begun + 1);
        assert_eq!(
            (after.floor_raises, after.engine_wakes),
            (2, 1),
            "a raise the engine read through wakes nothing"
        );
        ops.detach(&name, attachment);
    }

    // 2. End-to-end running host status & wakeup.
    {
        let f = Fixture::new("death-prune-status");
        write(&f, &[(".norn/config.toml", "[engine.semantic]\n")]);
        for index in 0..6 {
            write(&f, &[(&format!("docs/n{index}.md"), &format!("note {index}\n"))]);
        }
        let (engines, ops) = engines_and_ops(&f, Some(Duration::from_millis(20)));
        let (host, name, _lease) = host_over(&f, ops);
        let caught_up = |engine: &norn_wire::EngineStatus| {
            matches!(
                engine,
                norn_wire::EngineStatus::On {
                    freshness: Some(Freshness::Trailing { generations: 0, .. }),
                    coverage: Some(coverage),
                    ..
                } if coverage.embedded == coverage.total
            )
        };
        wait_for_engine(&host, &name, caught_up);
        engines.hold_owed_work();

        remove(&f, &["docs/n0.md", "docs/n1.md", "docs/n2.md", "docs/n3.md"]);
        wait_for_engine(&host, &name, |engine| {
            freshness_of(engine) == Some(Freshness::rescanning())
        });
        let reading = host.ops().death_prune_reading();
        assert!(reading.floor_raises >= 1, "{reading:?}");
        assert!(reading.engine_wakes >= 1, "{reading:?}");

        engines.release_owed_work();
        write(&f, &[("docs/n9.md", "note nine\n")]);
        wait_for_engine(&host, &name, caught_up);
    }
}
