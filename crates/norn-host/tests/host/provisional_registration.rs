//! Registration-time candidacy for the provisional first-read wait: a vault
//! with no store at registration lets its first read wait for its from-zero
//! build, while a reused, foreign or inaccessible store, and a registration
//! made or replaced over one, refuses its reads at once.
use norn_config::ConfigDirs;
use norn_config::registry::VaultRoot;
use norn_host::{
    ActiveFingerprints, ApplyEnd, ApplyProgress, AttachmentAdvisory, EntryOps, EntryReloadFailure,
    Host, JobFailure, LifecyclePolicy, MaintenanceTurn, PlanGround, ProductionEntryOps,
    ProductionPolicy, ProgressReporter, ReconcileWork, RecordRefusal, Registration, RegistryRead,
    ReloadJudgment, RetireRefusal, SemanticEngines,
};
use norn_store::ContentModel;
use norn_testkit::isolation::{self, Lease};
use norn_testkit::scratch::Scratch;
use norn_testkit::wait::{Budget, Observed, wait_until};
use norn_wire::{
    FindParams, GetParams, ResolutionTarget, RollingHealStatus, TrustState, UntrustedReason,
    VaultAddress, VaultName,
};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, atomic::AtomicBool};
use std::time::{Duration, Instant};

const BUDGET: Budget = Budget::new(Duration::from_secs(30), Duration::from_millis(50));

struct PreHeld {
    inner: ProductionEntryOps,
    hold: AtomicBool,
    gate: Arc<(Mutex<bool>, Condvar)>,
    /// Runs when a recovery has read the history and is about to write.
    before_settling: Option<Box<dyn Fn() + Send + Sync>>,
    /// Runs when a recovery has given the registration lock back.
    let_go: Option<Box<dyn Fn() + Send + Sync>>,
}
macro_rules! delegate {
    ($(fn $method:ident(&self $(, $arg:ident: $ty:ty)*) $(-> $ret:ty)?;)*) => {
        $(fn $method(&self $(, $arg: $ty)*) $(-> $ret)? {
            self.inner.$method($($arg),*)
        })*
    };
}

impl EntryOps for PreHeld {
    type Attachment = <ProductionEntryOps as EntryOps>::Attachment;
    #[cfg(feature = "induced-failure")]
    fn loading_read_boundary(&self, completed: bool) {
        self.inner.loading_read_boundary(completed);
    }

    fn attach(
        &self,
        registration: &Registration,
        progress: &ProgressReporter<Self::Attachment>,
    ) -> Result<Self::Attachment, JobFailure> {
        if self.hold.load(std::sync::atomic::Ordering::SeqCst) {
            let mut released = self.gate.0.lock().unwrap();
            while !*released {
                released = self.gate.1.wait(released).unwrap();
            }
        }
        self.inner.attach(registration, progress)
    }

    fn recover_audit(
        &self,
        registration: &Registration,
        recovery: &norn_wire::AuditRecovery,
        settle: &mut dyn FnMut(bool) -> bool,
    ) -> Result<norn_wire::VaultRecoverAuditReport, norn_wire::ErrorEnvelope> {
        self.inner
            .recover_audit(registration, recovery, &mut |take| {
                if take && let Some(run) = &self.before_settling {
                    run();
                }
                let stands = settle(take);
                if !take && let Some(run) = &self.let_go {
                    run();
                }
                stands
            })
    }

    delegate! {
        fn first_index_candidate(&self, registration: &Registration) -> bool;
        fn sweep_unregistered(&self, registered: &[VaultName]);
        fn trim_readers(&self, now: Instant);
        fn reconcile(&self, name: &VaultName, attachment: &mut Self::Attachment, work: ReconcileWork, progress: &ProgressReporter<Self::Attachment>) -> Result<(), JobFailure>;
        fn recover(&self, name: &VaultName, attachment: &mut Self::Attachment, progress: &ProgressReporter<Self::Attachment>) -> Result<(), JobFailure>;
        fn rebuild(&self, name: &VaultName, attachment: Self::Attachment, progress: &ProgressReporter<Self::Attachment>) -> Result<Self::Attachment, JobFailure>;
        fn poll(&self, name: &VaultName, attachment: &mut Self::Attachment) -> Result<Option<norn_fs::Batch>, JobFailure>;
        fn reload(&self, name: &VaultName, attachment: &mut Self::Attachment, progress: &ProgressReporter<Self::Attachment>) -> Result<ReloadJudgment, EntryReloadFailure>;
        fn judge_reload(&self, name: &VaultName, attachment: &Self::Attachment) -> Result<ReloadJudgment, EntryReloadFailure>;
        fn active_fingerprints(&self, attachment: &Self::Attachment) -> Option<ActiveFingerprints>;
        fn active_content_model(&self, attachment: &Self::Attachment) -> Arc<ContentModel>;
        fn control_root(&self, attachment: &Self::Attachment) -> Option<std::path::PathBuf>;
        fn plan_ground(&self, attachment: &Self::Attachment) -> Option<PlanGround>;
        fn apply(&self, name: &VaultName, attachment: &mut Self::Attachment, command: norn_wire::Verb, plan: norn_host::Asked, apply: &ApplyProgress, progress: &ProgressReporter<Self::Attachment>) -> Result<ApplyEnd, JobFailure>;
        fn withheld_trust(&self, attachment: &Self::Attachment) -> Option<UntrustedReason>;
        fn advisories(&self, attachment: &Self::Attachment) -> Vec<AttachmentAdvisory>;
        fn count_leg_mint(&self, statements: u64);
        fn semantic(&self) -> Option<&SemanticEngines>;
        fn mint_feed(&self, attachment: &Self::Attachment) -> Option<norn_store::FeedSource>;
        fn background_owed(&self, name: &VaultName) -> bool;
        fn background_unit(&self, name: &VaultName) -> norn_host::BackgroundUnit;
        fn rolling_heal(&self, attachment: &Self::Attachment) -> Option<RollingHealStatus>;
        fn maintenance_deadline(&self, attachment: &Self::Attachment) -> Option<Instant>;
        fn maintenance_owed(&self, name: &VaultName) -> bool;
        fn maintain_quiet(&self, name: &VaultName, attachment: &mut Self::Attachment, quiet: bool, turn: &mut MaintenanceTurn, progress: &ProgressReporter<Self::Attachment>) -> Result<(), JobFailure>;
        fn maintain(&self, name: &VaultName, attachment: &mut Self::Attachment) -> Result<(), JobFailure>;
        fn detach(&self, name: &VaultName, attachment: Self::Attachment);
        fn discard(&self, name: &VaultName);
        fn record(&self, registration: &Registration) -> Result<(), RecordRefusal>;
        fn retire(&self, registration: &Registration, keep_state: bool, standing: &[Registration]) -> Result<Option<norn_wire::ArchivedHistory>, RetireRefusal>;
        fn amend(&self, current: &Registration, amended: &Registration, standing: &[Registration]) -> Result<Option<norn_wire::UnsavedMark>, RetireRefusal>;
        fn set_audit(&self, name: &VaultName, change: &dyn Fn(&mut norn_wire::AuditSettings)) -> Result<(norn_wire::AuditSettings, Option<norn_wire::UnsavedMark>), RetireRefusal>;
        fn audit(&self, registration: Option<&Registration>, params: &norn_wire::AuditParams) -> Result<norn_wire::AuditReport, norn_wire::ErrorEnvelope>;
        fn audit_export(&self, registration: Option<&Registration>, params: &norn_wire::AuditExportParams) -> Result<norn_wire::AuditExportReport, norn_wire::ErrorEnvelope>;
        fn audit_archives(&self, params: &norn_wire::AuditArchivesParams) -> Result<norn_wire::AuditArchivesReport, norn_wire::ErrorEnvelope>;
        fn purge_audit(&self, params: &norn_wire::AuditPurgeParams, alone: &mut dyn FnMut(bool)) -> Result<norn_wire::AuditPurgeReport, norn_wire::ErrorEnvelope>;
        fn host_unit(&self) -> norn_host::BackgroundUnit;
        fn host_deadline(&self) -> Option<Instant>;
        fn audit_standing(&self) -> norn_host::AuditStanding<'_>;
    }
}

fn host(
    dirs: &ConfigDirs,
    root: &Path,
    hold: bool,
    gate: Arc<(Mutex<bool>, Condvar)>,
) -> Host<PreHeld> {
    let registration = Registration::new(
        VaultName::new("notes").unwrap(),
        VaultRoot::new(root).unwrap(),
    );
    // The fixture's scratch directory, outside the vault, takes the sentinel.
    let scratch = root
        .parent()
        .expect("the vault sits in its scratch directory");
    norn_fs::watch::settle_prior_changes(scratch, BUDGET.work()).unwrap();
    Host::new(
        RegistryRead::from_entries([registration]),
        PreHeld {
            inner: ProductionEntryOps::new(dirs.clone(), ProductionPolicy::new(2, 2).unwrap()),
            hold: AtomicBool::new(hold),
            gate,
            before_settling: None,
            let_go: None,
        },
        LifecyclePolicy {
            idle_after: Duration::from_secs(7200),
            worker_slots: 1,
            watch_poll_interval: Duration::from_millis(25),
            read_settle_bound: norn_host::READ_SETTLE_BOUND,
            background_threads: norn_host::BACKGROUND_THREADS,
            background_turn_budget: norn_host::BACKGROUND_TURN_BUDGET,
        },
    )
    .unwrap()
}

/// A first attach of this host over a store an earlier host finished: an
/// eligible Get, Find and count refuse at once, as canonical requests do, and
/// never wait for an early capability.
#[test]
fn probe_reused_store_first_attach_provisional_wait() {
    let scratch = Scratch::under(Path::new(env!("CARGO_TARGET_TMPDIR")), "review-reused").unwrap();
    let root = scratch.join("vault");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(root.join(".norn/schema.yaml"), "version: 1\n").unwrap();
    for n in 0..6 {
        std::fs::write(root.join(format!("doc{n}.md")), format!("# Doc {n}\n")).unwrap();
    }
    let dirs = ConfigDirs::new(scratch.join("config"), scratch.join("data")).unwrap();
    let _lease = Lease::hold(
        isolation::REAL_WATCHER,
        isolation::acquisition_budget(BUDGET),
    );
    let name = VaultName::new("notes").unwrap();
    let address = VaultAddress::name(name.clone());
    // First host: build the canonical store, then drop it (store is now Reused).
    {
        let gate = Arc::new((Mutex::new(true), Condvar::new()));
        let host = host(&dirs, &root, false, gate);
        let _d = host.demand(&name).unwrap();
        wait_until("first Ready", BUDGET, || match host.state(&name) {
            Ok(TrustState::Ready) => Observed::Met(()),
            r => Observed::pending(format!("{r:?}")),
        })
        .unwrap();
    }
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let host = host(&dirs, &root, true, gate.clone());
    let params = GetParams::new(address.clone(), ResolutionTarget::new("doc1").unwrap());
    let get = host.get(&params);
    let find = host.find(&FindParams::new(address.clone()));
    let count = host.count(&norn_wire::CountParams::new(address.clone()));
    let waits = host.read_evidence().settle_waits;
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    wait_until("second Ready", BUDGET, || match host.state(&name) {
        Ok(TrustState::Ready) => Observed::Met(()),
        r => Observed::pending(format!("{r:?}")),
    })
    .unwrap();
    assert!(host.get(&params).is_ok());
    for error in [get.unwrap_err(), find.unwrap_err(), count.unwrap_err()] {
        assert_eq!(error.code(), &norn_wire::ReasonCode::HostEntryNotReady);
        assert!(
            !error.message().contains("still being indexed"),
            "{error:?}"
        );
    }
    assert_eq!(
        waits, 0,
        "eligible requests waited during a reused store's first attach prologue"
    );
}

fn release(gate: &Arc<(Mutex<bool>, Condvar)>) {
    *gate.0.lock().unwrap_or_else(|p| p.into_inner()) = true;
    gate.1.notify_all();
}
struct ReleaseGate<'a>(&'a Arc<(Mutex<bool>, Condvar)>);
impl Drop for ReleaseGate<'_> {
    fn drop(&mut self) {
        release(self.0);
    }
}

#[derive(Default)]
struct CanonicalPause {
    reached: AtomicBool,
    gate: Arc<(Mutex<bool>, Condvar)>,
}
impl norn_host::LoadingProbe for CanonicalPause {
    fn at(&self, boundary: norn_host::LoadingBoundary) {
        if matches!(
            boundary,
            norn_host::LoadingBoundary::Published(norn_store::Step::Structure)
        ) {
            self.reached
                .store(true, std::sync::atomic::Ordering::Release);
            let held = self.gate.0.lock().unwrap();
            let (_held, timeout) = self
                .gate
                .1
                .wait_timeout_while(held, BUDGET.work(), |released| !*released)
                .unwrap();
            assert!(
                !timeout.timed_out(),
                "canonical construction was never released"
            );
        }
    }
}

fn fixture(label: &str) -> (Scratch, std::path::PathBuf, ConfigDirs, Lease) {
    let scratch = Scratch::under(Path::new(env!("CARGO_TARGET_TMPDIR")), label).unwrap();
    let root = scratch.join("vault");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(root.join(".norn/schema.yaml"), "version: 1\n").unwrap();
    std::fs::write(root.join("doc1.md"), "# Document\nWhole body.\n").unwrap();
    let dirs = ConfigDirs::new(scratch.join("config"), scratch.join("data")).unwrap();
    let lease = Lease::hold(
        isolation::REAL_WATCHER,
        isolation::acquisition_budget(BUDGET),
    );
    // FSEvents can deliver the fixture's writes after a host attaches, and a
    // case that builds its host itself never passes through `host`'s settle.
    norn_fs::watch::settle_prior_changes(scratch.root(), BUDGET.work()).unwrap();
    (scratch, root, dirs, lease)
}
fn name() -> VaultName {
    VaultName::new("notes").unwrap()
}
fn get() -> GetParams {
    GetParams::new(
        VaultAddress::name(name()),
        ResolutionTarget::new("doc1").unwrap(),
    )
}
fn assert_ordinary_refusals(host: &Host<PreHeld>) {
    let get = host.get(&get()).unwrap_err();
    let find = host
        .find(&FindParams::new(VaultAddress::name(name())))
        .unwrap_err();
    let count = host
        .count(&norn_wire::CountParams::new(VaultAddress::name(name())))
        .unwrap_err();
    for error in [get, find, count] {
        assert_eq!(error.code(), &norn_wire::ReasonCode::HostEntryNotReady);
        assert!(
            !error.message().contains("still being indexed"),
            "{error:?}"
        );
    }
    assert_eq!(host.read_evidence().settle_waits, 0);
    assert_eq!(host.read_evidence().settle_expiries, 0);
}

#[test]
fn a_fresh_first_public_caller_triggers_attachment_and_waits_for_its_own_capability() {
    let (_scratch, root, dirs, _lease) = fixture("registration-fresh-control");
    let preattach = Arc::new((Mutex::new(false), Condvar::new()));
    let canonical = Arc::new(CanonicalPause::default());
    let host = Host::new(
        RegistryRead::from_entries([Registration::new(name(), VaultRoot::new(&root).unwrap())]),
        PreHeld {
            inner: ProductionEntryOps::new(dirs, ProductionPolicy::new(2, 2).unwrap())
                .with_loading_probe(canonical.clone()),
            hold: AtomicBool::new(true),
            gate: preattach.clone(),
            before_settling: None,
            let_go: None,
        },
        LifecyclePolicy {
            idle_after: Duration::from_secs(7200),
            worker_slots: 1,
            watch_poll_interval: Duration::from_millis(25),
            read_settle_bound: norn_host::READ_SETTLE_BOUND,
            background_threads: norn_host::BACKGROUND_THREADS,
            background_turn_budget: norn_host::BACKGROUND_TURN_BUDGET,
        },
    )
    .unwrap();
    std::thread::scope(|scope| {
        let _pre_release = ReleaseGate(&preattach);
        let _canonical_release = ReleaseGate(&canonical.gate);
        let caller = scope.spawn(|| host.get(&get()));
        wait_until("first caller waiting before inner attach", BUDGET, || {
            if host.read_evidence().settle_waits > 0 {
                Observed::Met(())
            } else {
                Observed::pending("caller has not waited")
            }
        })
        .unwrap();
        assert!(!canonical.reached.load(std::sync::atomic::Ordering::Acquire));
        release(&preattach);
        wait_until("structure published before relations", BUDGET, || {
            if canonical.reached.load(std::sync::atomic::Ordering::Acquire) {
                Observed::Met(())
            } else {
                Observed::pending("structure not published")
            }
        })
        .unwrap();
        let answer = caller.join().unwrap().unwrap();
        assert!(matches!(
            answer.answer.reading.trust,
            TrustState::Warming { .. }
        ));
        assert!(
            serde_json::to_string(&answer.answer.report)
                .unwrap()
                .contains("Whole body.")
        );
        assert_eq!(host.read_evidence().settle_expiries, 0);
        release(&canonical.gate);
    });
}

#[test]
fn dynamic_registration_and_replacement_reobserve_storage_before_any_read() {
    use norn_wire::{RegisterParams, UnregisterParams, VaultChange, VaultReplace, VaultSetParams};
    for change in ["register", "reregister", "same-root", "move-root"] {
        let (scratch, root, dirs, _lease) = fixture("registration-composition");
        {
            let first = host(
                &dirs,
                &root,
                false,
                Arc::new((Mutex::new(true), Condvar::new())),
            );
            let _demand = first.demand(&name()).unwrap();
            wait_until("seed Ready", BUDGET, || {
                if first.state(&name()).unwrap() == TrustState::Ready {
                    Observed::Met(())
                } else {
                    Observed::pending("seed not ready")
                }
            })
            .unwrap();
        }
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let canonical = Arc::new(CanonicalPause::default());
        let host = Host::new(
            RegistryRead::from_entries([]),
            PreHeld {
                inner: ProductionEntryOps::new(dirs.clone(), ProductionPolicy::new(2, 2).unwrap())
                    .with_loading_probe(canonical.clone()),
                hold: AtomicBool::new(true),
                gate: gate.clone(),
                before_settling: None,
                let_go: None,
            },
            LifecyclePolicy {
                idle_after: Duration::from_secs(7200),
                worker_slots: 1,
                watch_poll_interval: Duration::from_millis(25),
                read_settle_bound: norn_host::READ_SETTLE_BOUND,
                background_threads: norn_host::BACKGROUND_THREADS,
                background_turn_budget: norn_host::BACKGROUND_TURN_BUDGET,
            },
        )
        .unwrap();
        let _release = ReleaseGate(&gate);
        let _release_canonical = ReleaseGate(&canonical.gate);
        let registration = Registration::new(name(), VaultRoot::new(&root).unwrap());
        host.vault_register(&RegisterParams::new(registration.clone()))
            .unwrap();
        match change {
            "reregister" => {
                host.vault_unregister(&UnregisterParams::new(name()).keeping_state())
                    .unwrap();
                host.vault_register(&RegisterParams::new(registration))
                    .unwrap();
            }
            "same-root" => {
                host.vault_set(
                    &VaultSetParams::new(name()).with_poll_backend(VaultChange::set(
                        norn_config::registry::PollBackend::Poll,
                    )),
                )
                .unwrap();
            }
            "move-root" => {
                let moved = scratch.join("other-vault");
                std::fs::create_dir_all(moved.join(".norn")).unwrap();
                std::fs::write(moved.join(".norn/schema.yaml"), "version: 1\n").unwrap();
                std::fs::write(moved.join("doc1.md"), "# Moved\nWhole body.\n").unwrap();
                norn_fs::watch::settle_prior_changes(scratch.root(), BUDGET.work()).unwrap();
                host.vault_set(
                    &VaultSetParams::new(name())
                        .with_root(VaultReplace::set(VaultRoot::new(&moved).unwrap())),
                )
                .unwrap();
            }
            _ => {}
        }
        if change == "move-root" {
            std::thread::scope(|scope| {
                let caller = scope.spawn(|| host.get(&get()));
                wait_until("replacement fresh caller waiting", BUDGET, || {
                    if host.read_evidence().settle_waits > 0 {
                        Observed::Met(())
                    } else {
                        Observed::pending("caller not waiting")
                    }
                })
                .unwrap();
                release(&gate);
                wait_until("fresh replacement structure", BUDGET, || {
                    if canonical.reached.load(std::sync::atomic::Ordering::Acquire) {
                        Observed::Met(())
                    } else {
                        Observed::pending("structure not published")
                    }
                })
                .unwrap();
                assert!(matches!(
                    caller.join().unwrap().unwrap().answer.reading.trust,
                    TrustState::Warming { .. }
                ));
                release(&canonical.gate);
            });
        } else {
            assert_ordinary_refusals(&host);
            release(&gate);
        }
    }
}

#[test]
fn foreign_and_inaccessible_storage_cannot_make_a_provisional_waiter() {
    use std::os::unix::fs::PermissionsExt;
    for state in ["foreign", "directory", "dangling-link", "unreadable"] {
        let (_scratch, root, dirs, _lease) = fixture("registration-conservative");
        let derived = dirs.derived_dir(&name());
        let ops = ProductionEntryOps::new(dirs.clone(), ProductionPolicy::new(2, 2).unwrap());
        std::fs::create_dir_all(&derived).unwrap();
        let store = derived.join("store.sqlite3");
        match state {
            "foreign" => std::fs::write(&store, "foreign storage").unwrap(),
            "directory" => std::fs::create_dir(&store).unwrap(),
            "dangling-link" => std::os::unix::fs::symlink("missing", &store).unwrap(),
            "unreadable" => {
                std::fs::set_permissions(&derived, std::fs::Permissions::from_mode(0o000)).unwrap()
            }
            _ => unreachable!(),
        }
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let host = Host::new(
            RegistryRead::from_entries([Registration::new(name(), VaultRoot::new(&root).unwrap())]),
            PreHeld {
                inner: ops,
                hold: AtomicBool::new(true),
                gate: gate.clone(),
                before_settling: None,
                let_go: None,
            },
            LifecyclePolicy {
                idle_after: Duration::from_secs(7200),
                worker_slots: 1,
                watch_poll_interval: Duration::from_millis(25),
                read_settle_bound: norn_host::READ_SETTLE_BOUND,
                background_threads: norn_host::BACKGROUND_THREADS,
                background_turn_budget: norn_host::BACKGROUND_TURN_BUDGET,
            },
        )
        .unwrap();
        // Restore permissions before unwinding or releasing attach; the candidate
        // was already observed by Host::new while the directory was unreadable.
        std::fs::set_permissions(&derived, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _release = ReleaseGate(&gate);
        assert_ordinary_refusals(&host);
        match state {
            "directory" => std::fs::remove_dir(&store).unwrap(),
            "unreadable" => {}
            _ => std::fs::remove_file(&store).unwrap(),
        }
        release(&gate);
    }
}

type Hook = Option<Box<dyn Fn() + Send + Sync>>;

/// A host that serves nothing yet, with what runs inside its recoveries.
fn recovering_host(dirs: &ConfigDirs, before_settling: Hook, let_go: Hook) -> Host<PreHeld> {
    Host::new(
        RegistryRead::from_entries([]),
        PreHeld {
            inner: ProductionEntryOps::new(dirs.clone(), ProductionPolicy::new(2, 2).unwrap()),
            hold: AtomicBool::new(false),
            gate: Arc::default(),
            before_settling,
            let_go,
        },
        LifecyclePolicy {
            idle_after: Duration::from_secs(7200),
            worker_slots: 1,
            watch_poll_interval: Duration::from_millis(25),
            read_settle_bound: norn_host::READ_SETTLE_BOUND,
            background_threads: norn_host::BACKGROUND_THREADS,
            background_turn_budget: norn_host::BACKGROUND_TURN_BUDGET,
        },
    )
    .unwrap()
}

/// A history of the registered vault at `root` that no change of the host's
/// made, so nothing needs to attach.
fn a_history(dirs: &ConfigDirs, root: &Path) -> norn_store::audit::History {
    let history = norn_store::audit::mint_history_id().unwrap();
    let made = norn_store::audit::History::create(
        &dirs.history_dir(&history).join("history.sqlite3"),
        &history,
        &name(),
        &VaultRoot::new(root).unwrap(),
        std::time::SystemTime::now(),
    )
    .unwrap();
    norn_config::registry::mutate(dirs, |registry| {
        let mut settings = registry.audit(&name()).unwrap();
        settings.history = Some(history);
        registry.set_audit(&name(), settings);
        Ok(())
    })
    .unwrap();
    made
}

/// **Another vault is registered while a recovery reads the files that a
/// pending record names**, which takes long for a change of many files. The
/// vault that is being recovered stays registered meanwhile.
#[test]
fn a_vault_is_registered_while_a_recovery_reads_the_files() {
    let (_scratch, root, dirs, _lease) = fixture("recovery-files");
    let work = root.with_file_name("work");
    std::fs::create_dir(&work).unwrap();
    let (reading, read) = std::sync::mpsc::sync_channel(1);
    let (go, gone) = std::sync::mpsc::sync_channel::<()>(1);
    let gone = Mutex::new(gone);
    let let_go = Box::new(move || {
        reading.send(()).unwrap();
        let _ = gone.lock().unwrap().recv_timeout(BUDGET.work());
    });
    let host = recovering_host(&dirs, None, Some(let_go));
    let register = |name: VaultName, root: &Path| {
        let registration = Registration::new(name, VaultRoot::new(root).unwrap());
        host.vault_register(&norn_wire::RegisterParams::new(registration))
            .map(|_| ())
    };
    register(name(), &root).unwrap();
    let id = norn_store::audit::mint_record_id().unwrap();
    let change = norn_store::audit::Change {
        id: &id,
        started: std::time::SystemTime::now(),
        command: norn_wire::Verb::Set,
        forced: false,
        root: &norn_wire::RootIdentity::from_device_and_inode(1, 2),
        build: "stopped",
        approval: None,
        skipped: &[],
        targets: &[],
    };
    a_history(&dirs, &root)
        .begin(&change, norn_store::audit::Capture::Metadata)
        .unwrap();
    std::thread::scope(|scope| {
        let recovery = scope.spawn(|| {
            let target = norn_wire::RegistrationTarget::Name(name());
            host.vault_recover_audit(&norn_wire::VaultRecoverAuditParams::recover(target))
        });
        let reads = read.recv_timeout(BUDGET.work() / 3);
        let (done, registered) = std::sync::mpsc::channel();
        let (register, work) = (&register, &work);
        scope.spawn(move || {
            let _ = done.send(register(VaultName::new("work").unwrap(), work));
        });
        let registered = registered.recv_timeout(BUDGET.work() / 3);
        let gone = host.vault_unregister(&norn_wire::UnregisterParams::new(name()));
        let _ = go.send(());
        reads.expect("the files are read with the lock given back");
        registered.expect("the registration waited").unwrap();
        gone.expect_err("it is being recovered");
        recovery.join().unwrap().unwrap();
    });
}

/// **No other registration waits while a recovery reads a history**, which
/// can take seconds. An edit that leaves the vault where it is does not stop
/// it, and one whose vault is unregistered by then is refused.
#[test]
fn registrations_change_while_a_recovery_reads() {
    let (_scratch, root, dirs, _lease) = fixture("recovery-reading");
    let work = root.with_file_name("work");
    std::fs::create_dir(&work).unwrap();
    let other = VaultName::new("work").unwrap();
    let (reading, read) = std::sync::mpsc::sync_channel(0);
    let (go, gone) = std::sync::mpsc::sync_channel::<()>(0);
    let gone = Mutex::new(gone);
    let before_settling = Box::new(move || {
        reading.send(()).unwrap();
        let _ = gone.lock().unwrap().recv_timeout(BUDGET.work());
    });
    let host = recovering_host(&dirs, Some(before_settling), None);
    for (name, root) in [(name(), &root), (other.clone(), &work)] {
        let registration = Registration::new(name, VaultRoot::new(root).unwrap());
        host.vault_register(&norn_wire::RegisterParams::new(registration))
            .unwrap();
    }
    drop(a_history(&dirs, &root));
    let set = |name: VaultName| {
        let change = norn_wire::VaultChange::set(norn_wire::PollBackend::Poll);
        host.vault_set(&norn_wire::VaultSetParams::new(name).with_poll_backend(change))
            .map(|_| ())
    };
    let unregister = || {
        host.vault_unregister(&norn_wire::UnregisterParams::new(name()))
            .map(|_| ())
    };
    type Edit<'e> = Box<dyn Fn() -> Result<(), norn_wire::ErrorEnvelope> + Send + 'e>;
    let edits: [(Edit<'_>, bool); 3] = [
        (Box::new(|| set(other.clone())), true),
        (Box::new(|| set(name())), true),
        (Box::new(unregister), false),
    ];
    for (edit, recovered) in edits {
        let answer = std::thread::scope(|scope| {
            let recovery = scope.spawn(|| {
                let target = norn_wire::RegistrationTarget::Name(name());
                host.vault_recover_audit(&norn_wire::VaultRecoverAuditParams::recover(target))
            });
            read.recv().unwrap();
            let (done, changes) = std::sync::mpsc::channel();
            scope.spawn(move || {
                let _ = done.send(edit());
            });
            let changes = changes.recv_timeout(BUDGET.work() / 2);
            let _ = go.send(());
            changes.expect("a change waited").expect("the change");
            recovery.join().unwrap()
        });
        match recovered {
            true => drop(answer.expect("recovered")),
            false => assert_eq!(
                answer.expect_err("it changed").code(),
                &norn_wire::ReasonCode::HostRegistrationChanged
            ),
        }
    }
}
