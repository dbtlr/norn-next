use std::num::NonZeroUsize;
use std::os::unix::fs::MetadataExt;

use norn_config::transitions::{Consent, Direction, Pending, Record};
use norn_embed::{Embedder, Model, StubEmbedder};
use norn_wire::{
    Attention, CheckCost, Compatibility, DoctorRegistryParams, ErrorDetail, ReasonCode,
    StatusParams, StatusReport, TransitionWithheld, TrustState, VaultChange, VaultSetParams,
};

use crate::semantic::{SIDECAR_FILE, SemanticEngines};

/// The build every case's host serves as, unless it names another.
const THIS: &str = "0.2.0+bbbbbbbb";
/// The build that activated the registration before this one.
const OLD: &str = "0.1.0+aaaaaaaa";
/// A build after this one.
const NEWER: &str = "0.3.0+cccccccc";

const ENABLED: &str = "[engine.semantic]\nenabled = true\n";

/// One installation: the fixture's vault and directories, with the semantic
/// engine enabled in the vault's config.
struct Case {
    f: Fixture,
    dirs: ConfigDirs,
}

impl Case {
    fn new(label: &str) -> Self {
        let f = Fixture::new(label);
        for index in 0..3 {
            fs::write(
                f.vault().join(format!("note-{index}.md")),
                format!("# Note {index}\n\nbody {index}\n"),
            )
            .unwrap();
        }
        fs::write(f.vault().join(".norn/config.toml"), ENABLED).unwrap();
        norn_fs::watch::settle_prior_changes(f.root.root(), lifecycle_budget().work()).unwrap();
        let dirs = ConfigDirs::new(f.root.join("config"), f.root.join("data")).unwrap();
        Case { f, dirs }
    }

    fn name(&self) -> VaultName {
        self.f.registration().name
    }

    /// A host serving as `build` over the case's registrations.
    fn host_with(
        &self,
        build: &str,
        registrations: Vec<Registration>,
    ) -> (crate::Host<ProductionEntryOps>, Arc<SemanticEngines>) {
        self.host_configured(build, registrations, |ops| ops)
    }

    /// [`Case::host_with`], its ops as `configure` leaves them.
    fn host_configured(
        &self,
        build: &str,
        registrations: Vec<Registration>,
        configure: impl FnOnce(ProductionEntryOps) -> ProductionEntryOps,
    ) -> (crate::Host<ProductionEntryOps>, Arc<SemanticEngines>) {
        let engines = SemanticEngines::new(self.dirs.clone());
        let ops = configure(
            ProductionEntryOps::new(self.dirs.clone(), ProductionPolicy::new(64, 2).unwrap())
                .with_semantic(Arc::clone(&engines))
                .with_build(build),
        );
        let host = crate::Host::new(
            crate::RegistryRead::from_entries(registrations),
            ops,
            crate::LifecyclePolicy {
                idle_after: Duration::from_secs(60),
                worker_slots: WORKER_SLOTS,
                watch_poll_interval: Duration::from_millis(50),
                read_settle_bound: crate::READ_SETTLE_BOUND,
                background_threads: BACKGROUND_THREADS,
                background_turn_budget: Duration::from_secs(5),
            },
        )
        .unwrap();
        (host, engines)
    }

    fn host(&self, build: &str) -> (crate::Host<ProductionEntryOps>, Arc<SemanticEngines>) {
        self.host_with(build, vec![self.f.registration()])
    }

    fn ledger_path(&self) -> PathBuf {
        self.dirs.config_dir().join("transitions.toml")
    }

    /// The ledger's bytes and the inode they stand at.
    fn ledger_file(&self) -> Option<(Vec<u8>, u64)> {
        let bytes = fs::read(self.ledger_path()).ok()?;
        let inode = fs::metadata(self.ledger_path()).unwrap().ino();
        Some((bytes, inode))
    }

    #[allow(clippy::disallowed_methods)] // The case arranges the host's ledger.
    fn record(&self) -> Option<Record> {
        norn_config::transitions::read(&self.dirs)
            .unwrap()
            .get(&self.name())
            .cloned()
    }

    /// Write the record `arrange` makes of a fresh one for the registration,
    /// as a build before this host's, or preparation, would have.
    #[allow(clippy::disallowed_methods)] // The case arranges the host's ledger.
    fn arrange(&self, arrange: impl FnOnce(&mut Record)) {
        let mut record = Record::new(self.f.registration().root);
        record.root_identity = Some(self.root_identity());
        arrange(&mut record);
        let name = self.name();
        norn_config::transitions::mutate(&self.dirs, |ledger| {
            ledger.insert(name, record);
            Ok(())
        })
        .unwrap();
    }

    fn root_identity(&self) -> String {
        crate::transition::identity_text(norn_fs::readable_directory(&self.f.vault()).unwrap())
    }

    fn derived(&self) -> PathBuf {
        self.dirs.derived_dir(&self.name())
    }

    /// A sidecar written for a model this build does not embed with.
    fn foreign_sidecar(&self) {
        let embedder =
            StubEmbedder::with_model(Model::new("other", "9"), NonZeroUsize::new(8).unwrap())
                .unwrap();
        drop(norn_semantic::Engine::open(self.derived().join(SIDECAR_FILE), Arc::new(embedder)).unwrap());
    }

    fn sidecar_is_this_builds(&self) -> bool {
        matches!(
            norn_semantic::Engine::inspect_at_rest(
                &self.derived().join(SIDECAR_FILE),
                StubEmbedder::new().model()
            ),
            Ok(norn_store::AtRest::Kept)
        )
    }
}

fn pending(previous: &str, target: &str, consent: Option<Consent>) -> Pending {
    Pending {
        previous: Some(previous.to_string()),
        target: target.to_string(),
        direction: Direction::Upgrade,
        class: Compatibility::EmbeddingsDiscarded,
        offline: false,
        consent,
    }
}

/// Demand `name`, and wait until it stands where `standing` says it is met.
fn demand_until(
    host: &crate::Host<ProductionEntryOps>,
    name: &VaultName,
    what: &str,
    standing: impl Fn(&Result<TrustState, norn_wire::ErrorEnvelope>) -> bool,
) -> Result<TrustState, norn_wire::ErrorEnvelope> {
    let lease = host.demand(name).unwrap();
    let met = wait_until(what, lifecycle_budget(), || {
        let state = host.state(name);
        if standing(&state) {
            Observed::Met(state)
        } else {
            Observed::Pending(format!("the state is {state:?}"))
        }
    })
    .unwrap_or_else(|failure| panic!("{failure}"));
    drop(lease);
    met
}

fn ready(host: &crate::Host<ProductionEntryOps>, name: &VaultName) {
    let _ = demand_until(host, name, "Ready", |state| {
        state.as_ref().ok() == Some(&TrustState::Ready)
    });
}

/// Demand `name` until it stands parked under `vault/transition-withheld`,
/// answering the withheld detail.
fn withheld(host: &crate::Host<ProductionEntryOps>, name: &VaultName) -> TransitionWithheld {
    let refused = demand_until(host, name, "a transition park", |state| {
        state
            .as_ref()
            .is_err_and(|refusal| refusal.code() == &ReasonCode::VaultTransitionWithheld)
    })
    .unwrap_err();
    match refused.detail() {
        ErrorDetail::TransitionWithheld { withheld, .. } => withheld.clone(),
        other => panic!("the park carries {other:?}"),
    }
}

/// Wait until nothing of the host's own runs against `name`.
///
/// The attach that parks a vault publishes the park before its leg ends, and
/// a registration change asked before that end is refused as held. Nothing
/// starts over a parked entry without a demand, so a vault found at rest
/// under its park stays at rest until the case asks something of it.
fn at_rest(host: &crate::Host<ProductionEntryOps>, name: &VaultName) {
    wait_until("the host's own work to end", lifecycle_budget(), || {
        let work = host.work_in_flight(name).unwrap();
        if work.is_quiet() {
            Observed::Met(())
        } else {
            Observed::Pending(format!("{work:?}"))
        }
    })
    .unwrap_or_else(|failure| panic!("{failure}"));
}

fn discard_of(withheld: &TransitionWithheld) -> String {
    match withheld {
        TransitionWithheld::RegenerationUnapproved { discard, .. } => discard.clone(),
        other => panic!("withheld as {other:?}"),
    }
}

fn find(name: &VaultName) -> norn_wire::FindParams {
    norn_wire::FindParams::new(norn_wire::VaultAddress::name(name.clone()))
}

fn roll_up(host: &crate::Host<ProductionEntryOps>) -> norn_wire::RollUp {
    match host.vault_status(&StatusParams::new()) {
        Ok(StatusReport::RollUp { roll_up, .. }) => roll_up,
        other => panic!("the roll-up answered {other:?}"),
    }
}

/// The guard's judgment of one registration: one root, two control files,
/// two databases.
const ONE_JUDGMENT: CheckCost = CheckCost {
    registrations: 1,
    roots_listed: 1,
    control_files_read: 2,
    databases_inspected: 2,
};

/// **A restart of the same build runs no guard and writes nothing**: the
/// ledger's bytes and inode stand as the first attach left them.
#[test]
fn a_same_build_restart_runs_no_guard_and_writes_nothing() {
    let case = Case::new("transition-same-build");
    let (host, _) = case.host(THIS);
    ready(&host, &case.name());
    drop(host);
    let before = case.ledger_file().expect("the first attach recorded its activation");

    let (host, _) = case.host(THIS);
    ready(&host, &case.name());
    assert_eq!(host.ops().guard_cost(), CheckCost::default());
    drop(host);
    assert_eq!(case.ledger_file(), Some(before));
}

/// The case's registration and `peers` more beside it, each a vault of one
/// note.
fn registrations(case: &Case, peers: usize) -> Vec<Registration> {
    let mut all = vec![case.f.registration()];
    for index in 0..peers {
        let root = case.f.root.join(format!("peer-{index}"));
        fs::create_dir_all(root.join(".norn")).unwrap();
        fs::write(root.join("a.md"), format!("# Peer {index}\n")).unwrap();
        all.push(Registration::new(
            VaultName::new(format!("peer-{index}")).unwrap(),
            VaultRoot::new(&root).unwrap(),
        ));
    }
    all
}

/// Start a host serving as `build` over `registrations`, bring every one to
/// `Ready`, and answer how many times it parsed the ledger.
fn ledger_parses_warming(case: &Case, build: &str, registrations: &[Registration]) -> u64 {
    let (host, _) = case.host_with(build, registrations.to_vec());
    for registration in registrations {
        ready(&host, &registration.name);
    }
    host.ops().evidence.read().ledger_parses
}

/// **A same-build restart parses the ledger once, whatever the number of
/// registrations**: each attach after the first is answered by the snapshot
/// the host holds, so warming every registration costs no ledger parse per
/// attach.
#[test]
fn a_same_build_restart_parses_the_ledger_once_whatever_the_registration_count() {
    for peers in [0, 3] {
        let case = Case::new(&format!("transition-parse-restart-{peers}"));
        let all = registrations(&case, peers);
        ledger_parses_warming(&case, THIS, &all);
        let before = case.ledger_file().expect("the first start recorded activations");
        assert_eq!(
            ledger_parses_warming(&case, THIS, &all),
            1,
            "a restart over {} registrations",
            all.len()
        );
        assert_eq!(case.ledger_file(), Some(before), "the restart wrote nothing");
    }
}

/// **A version change parses the ledger once, whatever the number of
/// registrations**: every activation lands through the snapshot the host
/// keeps current with its own writes, so warming all of them after the
/// change parses the file once rather than once per attach and activation.
#[test]
fn a_version_change_parses_the_ledger_once_whatever_the_registration_count() {
    for peers in [0, 3] {
        let case = Case::new(&format!("transition-parse-change-{peers}"));
        let all = registrations(&case, peers);
        ledger_parses_warming(&case, OLD, &all);
        assert_eq!(
            ledger_parses_warming(&case, THIS, &all),
            1,
            "a version change over {} registrations",
            all.len()
        );
        #[allow(clippy::disallowed_methods)] // The case reads the host's ledger.
        let ledger = norn_config::transitions::read(&case.dirs).unwrap();
        for registration in &all {
            assert_eq!(
                ledger.get(&registration.name).unwrap().activated.as_deref(),
                Some(THIS),
                "`{}` recorded this build's activation",
                registration.name
            );
        }
    }
}

/// **A preparation between two attaches is never lost, and a file changed
/// by anything but the host is read again.** The host's own preparation,
/// landing between two activations, survives the second; a record another
/// writer puts in the file afterwards is what the next attach's guard reads
/// — it runs for the build that record names — and what that attach's
/// activation keeps, at one parse for the changed file.
#[test]
fn a_preparation_between_attaches_survives_and_an_outside_change_is_read_again() {
    let case = Case::new("transition-parse-between");
    let all = registrations(&case, 2);
    let (prepared, peer, outside) = (&all[0], &all[1], &all[2]);
    let (host, _) = case.host_with(THIS, all.clone());
    ready(&host, &prepared.name);
    host.transition_prepare(&request(vec![described(&case)]))
        .unwrap();
    let pending = case.record().unwrap().pending;
    assert_eq!(pending.as_ref().map(|pending| pending.target.as_str()), Some(NEWER));
    ready(&host, &peer.name);
    assert_eq!(case.record().unwrap().pending, pending, "the preparation survived");

    let parses = host.ops().evidence.read().ledger_parses;
    let mut record = Record::new(outside.root.clone());
    record.activated = Some(OLD.to_string());
    record.pending = Some(pending_for(THIS, NEWER));
    #[allow(clippy::disallowed_methods)] // The case plays a writer other than the host.
    norn_config::transitions::mutate(&case.dirs, |ledger| {
        ledger.insert(outside.name.clone(), record);
        Ok(())
    })
    .unwrap();
    ready(&host, &outside.name);
    assert_eq!(
        host.ops().guard_cost().registrations,
        1,
        "the guard read the record the outside writer left"
    );
    assert_eq!(host.ops().evidence.read().ledger_parses, parses + 1);

    #[allow(clippy::disallowed_methods)] // The case reads the host's ledger.
    let ledger = norn_config::transitions::read(&case.dirs).unwrap();
    for registration in &all {
        assert_eq!(
            ledger.get(&registration.name).unwrap().activated.as_deref(),
            Some(THIS)
        );
    }
    assert_eq!(ledger.get(&prepared.name).unwrap().pending, pending);
    assert_eq!(
        ledger.get(&outside.name).unwrap().pending,
        Some(pending_for(THIS, NEWER)),
        "the outside record's preparation survived this build's activation"
    );
}

/// A lossless transition prepared from `previous` for `target`.
fn pending_for(previous: &str, target: &str) -> Pending {
    Pending {
        class: Compatibility::LosslessWork,
        ..pending(previous, target, None)
    }
}

/// **A new registration attaches as it always has** — no record and no
/// derived state, so no guard — and records its activation.
#[test]
fn a_new_registration_attaches_unguarded_and_records_its_activation() {
    let case = Case::new("transition-new");
    let (host, _) = case.host(THIS);
    ready(&host, &case.name());
    assert_eq!(host.ops().guard_cost(), CheckCost::default());
    let record = case.record().expect("the activation is recorded");
    assert_eq!(record.activated.as_deref(), Some(THIS));
    assert_eq!(record.root, case.f.registration().root);
    assert_eq!(record.root_identity, Some(case.root_identity()));
    assert_eq!(record.pending, None);
}

/// **A lossless version change proceeds**: the status carries the
/// `version_transition` advisory naming both builds, the direction and the
/// work; the activation is recorded and the pending record prepared for this
/// build is consumed. **Unchanged documents cost no embedding**: the sidecar
/// the previous build wrote is kept across the index rebuild. The guard read
/// one root, two control files and two databases.
#[test]
fn a_lossless_version_change_proceeds_keeping_every_embedding() {
    let case = Case::new("transition-lossless");
    let (host, engines) = case.host(OLD);
    let name = case.name();
    let _lease = host.demand(&name).unwrap();
    wait_until("the previous build's embeddings", lifecycle_budget(), || {
        if host.state(&name).ok() == Some(TrustState::Ready)
            && !engines.owes_work(&name)
            && engines.reading().pages_committed >= 1
        {
            Observed::Met(())
        } else {
            Observed::pending("the previous build is embedding")
        }
    })
    .unwrap();
    drop(_lease);
    drop(host);
    assert_eq!(case.record().unwrap().activated.as_deref(), Some(OLD));
    // The index must be built again, which is lossless; the sidecar stands.
    Store::discard_at(&case.derived().join(STORE_FILE)).unwrap();
    let mut prepared = case.record().unwrap();
    prepared.pending = Some(Pending {
        class: Compatibility::LosslessWork,
        ..pending(OLD, THIS, None)
    });
    case.arrange(|record| *record = prepared);

    let (host, engines) = case.host(THIS);
    let _lease = host.demand(&name).unwrap();
    wait_until("this build's attach and drain", lifecycle_budget(), || {
        if host.state(&name).ok() == Some(TrustState::Ready) && !engines.owes_work(&name) {
            Observed::Met(())
        } else {
            Observed::pending("this build is attaching")
        }
    })
    .unwrap();
    assert_eq!(engines.reading().pages_committed, 0, "no document was embedded again");
    assert_eq!(host.ops().guard_cost(), ONE_JUDGMENT);
    let status = super::status::status_of(&host, &name);
    assert!(
        status.advisories.contains(&norn_wire::Advisory::version_transition(
            OLD,
            THIS,
            Direction::Upgrade,
            vec![norn_wire::PlannedWork::BuildIndex],
        )),
        "{:?}",
        status.advisories
    );
    // Standing Ready ended the answer advisory.
    let found = host.find(&find(&name)).unwrap();
    assert!(found.answer.advisories.is_empty(), "{:?}", found.answer.advisories);
    let record = case.record().unwrap();
    assert_eq!(record.activated.as_deref(), Some(THIS));
    assert_eq!(record.pending, None, "the record prepared for this build is consumed");
    assert_eq!(
        status.transition,
        Some(norn_wire::VaultTransition::new(Some(THIS.to_string()), None))
    );
}

/// **The guard's cost follows control files and metadata, never
/// documents**: a vault twenty times larger costs the same judgment.
#[test]
fn the_guard_costs_the_same_whatever_the_vault_holds() {
    let cost = |documents: usize| {
        let case = Case::new(&format!("transition-cost-{documents}"));
        for index in 0..documents {
            fs::write(case.f.vault().join(format!("more-{index}.md")), "# More\n").unwrap();
        }
        case.arrange(|record| record.activated = Some(OLD.to_string()));
        let (host, _) = case.host(THIS);
        ready(&host, &case.name());
        host.ops().guard_cost()
    };
    assert_eq!(cost(2), ONE_JUDGMENT);
    assert_eq!(cost(40), ONE_JUDGMENT);
}

/// **Embeddings a version change would discard are withheld without
/// consent**, and consent voided by a changed root identity, a changed
/// registration field or another target withholds them too. **Matching
/// consent proceeds**, and the sidecar is rebuilt for this build's model.
#[test]
fn a_discard_proceeds_only_with_consent_that_still_matches() {
    let case = Case::new("transition-discard");
    let name = case.name();
    case.foreign_sidecar();
    case.arrange(|record| record.activated = Some(OLD.to_string()));
    let (host, _) = case.host(THIS);
    let parked = withheld(&host, &name);
    let discard = discard_of(&parked);
    assert!(discard.contains("other/9"), "{discard}");
    assert!(!case.derived().join(STORE_FILE).exists(), "the park opened nothing");

    let consent = |target: &str, identity: &str, discard: &str| Consent {
        target: target.to_string(),
        root_identity: identity.to_string(),
        discard: discard.to_string(),
    };
    let identity = case.root_identity();
    for (why, arranged) in [
        (
            "another root",
            pending(OLD, THIS, Some(consent(THIS, "1:1", &discard))),
        ),
        (
            "another target",
            pending(OLD, NEWER, Some(consent(NEWER, &identity, &discard))),
        ),
        (
            "another discard",
            pending(OLD, THIS, Some(consent(THIS, &identity, "something else"))),
        ),
    ] {
        case.arrange(|record| {
            record.activated = Some(OLD.to_string());
            record.pending = Some(arranged);
        });
        assert_eq!(discard_of(&withheld(&host, &name)), discard, "{why}");
    }
    case.arrange(|record| {
        record.activated = Some(OLD.to_string());
        record.poll_backend = Some(norn_config::registry::PollBackend::Poll);
        record.pending = Some(pending(OLD, THIS, Some(consent(THIS, &identity, &discard))));
    });
    discard_of(&withheld(&host, &name));

    case.arrange(|record| {
        record.activated = Some(OLD.to_string());
        record.pending = Some(pending(OLD, THIS, Some(consent(THIS, &identity, &discard))));
    });
    ready(&host, &name);
    wait_until("the sidecar rebuilt", lifecycle_budget(), || {
        if case.sidecar_is_this_builds() {
            Observed::Met(())
        } else {
            Observed::pending("the sidecar is another model's")
        }
    })
    .unwrap();
    let record = case.record().unwrap();
    assert_eq!(record.activated.as_deref(), Some(THIS));
    assert_eq!(record.pending, None);
}

/// **Authored config this build cannot read parks the vault `blocked`** with
/// the check's findings. A read neither withdraws the park nor runs the guard
/// again; once the file is repaired, the demand that asks for the acquisition
/// does, and the vault serves.
#[test]
fn a_blocked_vault_serves_once_repaired_and_demanded() {
    let case = Case::new("transition-blocked");
    let name = case.name();
    let config = case.f.vault().join(".norn/config.toml");
    fs::write(&config, "engine = 3\n").unwrap();
    case.arrange(|record| record.activated = Some(OLD.to_string()));
    let (host, _) = case.host(THIS);
    let TransitionWithheld::Blocked { findings, .. } = withheld(&host, &name) else {
        panic!("not blocked");
    };
    assert_eq!(findings[0].subject, "config");
    assert_eq!(findings[0].path.as_deref(), config.to_str());
    let refused = host.find(&find(&name)).unwrap_err();
    assert_eq!(refused.code(), &ReasonCode::VaultTransitionWithheld);
    assert_eq!(refused.fault_class(), norn_wire::FaultClass::Operator);

    fs::write(&config, ENABLED).unwrap();
    let judged = host.ops().guard_cost().registrations;
    let refused = host.find(&find(&name)).unwrap_err();
    assert_eq!(refused.code(), &ReasonCode::VaultTransitionWithheld, "a read withdraws no park");
    assert_eq!(host.ops().guard_cost().registrations, judged);

    ready(&host, &name);
    assert_eq!(case.record().unwrap().activated.as_deref(), Some(THIS));
}

/// **An unavailable root fails the attach as it always has**, and leaves the
/// ledger untouched; when the root returns, the next attach runs the guard
/// and proceeds.
#[test]
fn an_offline_root_keeps_the_obligation_until_it_returns() {
    let case = Case::new("transition-offline");
    let name = case.name();
    case.arrange(|record| record.activated = Some(OLD.to_string()));
    let before = case.ledger_file().unwrap();
    let away = case.f.root.join("away");
    fs::rename(case.f.vault(), &away).unwrap();
    let (host, _) = case.host(THIS);
    let refused = demand_until(&host, &name, "the root's refusal", |state| {
        state.as_ref().is_err_and(|refusal| {
            matches!(
                refusal.detail(),
                ErrorDetail::EntryUntrusted {
                    reason: norn_wire::UntrustedReason::EnvironmentalRefusal { .. },
                    ..
                }
            )
        })
    });
    assert!(refused.is_err());
    assert_eq!(case.ledger_file(), Some(before));

    fs::rename(&away, case.f.vault()).unwrap();
    // FSEvents can deliver the root's return after the next watch's history
    // marker, which would read as lost coverage at the attach this asserts on.
    norn_fs::watch::settle_prior_changes(&case.f.vault(), lifecycle_budget().work()).unwrap();
    ready(&host, &name);
    assert_eq!(case.record().unwrap().activated.as_deref(), Some(THIS));
}

/// **Two version switches**: a record prepared for another build grants this
/// one nothing — its consent is void, so a discard is withheld and the
/// obligation kept — and once this build's own check is safe its activation
/// supersedes the record.
#[test]
fn a_third_build_guards_and_supersedes_only_on_its_own_safe_check() {
    let case = Case::new("transition-third-build");
    let name = case.name();
    case.foreign_sidecar();
    let prepared = pending(
        OLD,
        NEWER,
        Some(Consent {
            target: NEWER.to_string(),
            root_identity: case.root_identity(),
            discard: "anything".to_string(),
        }),
    );
    case.arrange(|record| {
        record.activated = Some(OLD.to_string());
        record.pending = Some(prepared.clone());
    });
    let (host, _) = case.host(THIS);
    withheld(&host, &name);
    assert_eq!(case.record().unwrap().pending, Some(prepared));

    norn_semantic::Engine::discard_at(&case.derived().join(SIDECAR_FILE)).unwrap();
    ready(&host, &name);
    let record = case.record().unwrap();
    assert_eq!(record.activated.as_deref(), Some(THIS));
    assert_eq!(record.pending, None, "a safe check by a third build supersedes it");
}

/// **The build a record was prepared away from never consumes it**: a host
/// that kept serving it attaches as before, refreshing what it may, and
/// leaves the pending record exactly as it stood.
#[test]
fn the_previous_build_never_removes_or_rewrites_pending() {
    let case = Case::new("transition-previous");
    let name = case.name();
    let prepared = pending(OLD, NEWER, None);
    case.arrange(|record| {
        record.activated = Some(OLD.to_string());
        record.pending = Some(prepared.clone());
        // A stale identity, so the activation writes.
        record.root_identity = Some("1:1".to_string());
    });
    let (host, _) = case.host(OLD);
    ready(&host, &name);
    assert_eq!(host.ops().guard_cost(), CheckCost::default());
    let record = case.record().unwrap();
    assert_eq!(record.root_identity, Some(case.root_identity()));
    assert_eq!(record.pending, Some(prepared));
}

/// **An attach interrupted between the store's open and the activation
/// write leaves the obligation**: the next attach runs the guard again.
#[test]
fn an_interrupted_activation_guards_again() {
    let case = Case::new("transition-interrupted");
    let name = case.name();
    case.arrange(|record| record.activated = Some(OLD.to_string()));
    let (host, _) = case.host(THIS);
    host.ops().interrupt_next_activation();
    demand_until(&host, &name, "the interrupted attach", |state| {
        state.as_ref().is_err_and(|refusal| {
            matches!(
                refusal.detail(),
                ErrorDetail::EntryUntrusted {
                    reason: norn_wire::UntrustedReason::EnvironmentalRefusal { detail, .. },
                    ..
                } if detail.contains("interrupted before its activation")
            )
        })
    })
    .unwrap_err();
    assert_eq!(case.record().unwrap().activated.as_deref(), Some(OLD));
    assert_eq!(host.ops().guard_cost().registrations, 1);

    ready(&host, &name);
    assert_eq!(host.ops().guard_cost().registrations, 2, "the guard ran again");
    assert_eq!(case.record().unwrap().activated.as_deref(), Some(THIS));
}

/// **An activation the ledger cannot record fails the attach before anything
/// publishes.** Serving on would leave the record naming the previous build
/// over state this build now owns, so that build, started again, would open it
/// without its guard. Once the ledger takes writes again, the next attach
/// judges the vault afresh and records the activation.
#[test]
fn an_unrecordable_activation_fails_the_attach_and_publishes_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let case = Case::new("transition-unrecordable");
    let name = case.name();
    case.arrange(|record| record.activated = Some(OLD.to_string()));
    let config = case.dirs.config_dir().to_path_buf();
    let (host, _) = case.host(THIS);
    fs::set_permissions(&config, fs::Permissions::from_mode(0o500)).unwrap();
    let refused = demand_until(&host, &name, "the unrecorded attach", |state| {
        state.as_ref().is_err_and(|refusal| {
            matches!(
                refusal.detail(),
                ErrorDetail::EntryUntrusted {
                    reason: norn_wire::UntrustedReason::EnvironmentalRefusal { .. },
                    ..
                }
            )
        })
    });
    fs::set_permissions(&config, fs::Permissions::from_mode(0o700)).unwrap();
    let refusal = refused.unwrap_err();
    match refusal.detail() {
        ErrorDetail::EntryUntrusted {
            reason: norn_wire::UntrustedReason::EnvironmentalRefusal { detail, .. },
            ..
        } => assert!(
            detail.contains("transitions.toml"),
            "the refusal names the ledger: {detail}"
        ),
        other => panic!("the attach refused with {other:?}"),
    }
    assert_eq!(case.record().unwrap().activated.as_deref(), Some(OLD));

    ready(&host, &name);
    assert_eq!(case.record().unwrap().activated.as_deref(), Some(THIS));
}

/// **A ledger this build refuses parks every registration** under
/// `host/transition-ledger-refused`, naming the file and the remedy, and
/// opens nothing; status and doctor still answer, doctor naming the ledger as
/// a machine finding.
#[test]
fn a_refused_ledger_parks_every_registration_and_opens_nothing() {
    let case = Case::new("transition-refused-ledger");
    let peer_root = case.f.root.join("peer");
    fs::create_dir_all(peer_root.join(".norn")).unwrap();
    let peer = Registration::new(
        VaultName::new("peer").unwrap(),
        VaultRoot::new(&peer_root).unwrap(),
    );
    fs::create_dir_all(case.dirs.config_dir()).unwrap();
    fs::write(case.ledger_path(), "version = 2\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(case.dirs.config_dir(), fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(case.ledger_path(), fs::Permissions::from_mode(0o600)).unwrap();
    }
    let (host, _) = case.host_with(THIS, vec![case.f.registration(), peer.clone()]);
    for name in [case.name(), peer.name.clone()] {
        let refused = demand_until(&host, &name, "the ledger park", |state| {
            state
                .as_ref()
                .is_err_and(|refusal| refusal.code() == &ReasonCode::HostTransitionLedgerRefused)
        })
        .unwrap_err();
        assert_eq!(refused.fault_class(), norn_wire::FaultClass::Operator);
        let ErrorDetail::TransitionLedgerRefused { path, remedy, .. } = refused.detail() else {
            panic!("{refused:?}");
        };
        assert_eq!(path.as_str(), case.ledger_path().to_str().unwrap());
        assert!(remedy.contains("later build wrote this file"), "{remedy}");
        assert!(!case.dirs.derived_dir(&name).join(STORE_FILE).exists());
    }
    let doctor = host.doctor_registry(&DoctorRegistryParams::new());
    assert_eq!(doctor.machine.len(), 1, "{doctor:?}");
    assert_eq!(doctor.machine[0].subject, "transition ledger");
    assert_eq!(doctor.machine[0].path.as_deref(), case.ledger_path().to_str());
    assert_eq!(fs::read(case.ledger_path()).unwrap(), b"version = 2\n");
}

/// **A withheld registration holds back no other**: its peer attaches and
/// serves, and status and doctor name the withheld one's park.
#[test]
fn a_healthy_peer_serves_beside_a_withheld_registration() {
    let case = Case::new("transition-peer");
    let peer_root = case.f.root.join("peer");
    fs::create_dir_all(peer_root.join(".norn")).unwrap();
    fs::write(peer_root.join("a.md"), "# A\n").unwrap();
    let peer = Registration::new(
        VaultName::new("peer").unwrap(),
        VaultRoot::new(&peer_root).unwrap(),
    );
    fs::write(case.f.vault().join(".norn/config.toml"), "engine = 3\n").unwrap();
    case.arrange(|record| record.activated = Some(OLD.to_string()));
    let (host, _) = case.host_with(THIS, vec![case.f.registration(), peer.clone()]);
    withheld(&host, &case.name());
    ready(&host, &peer.name);
    assert!(host.find(&find(&peer.name)).is_ok());
    let parked = |attention: &[Attention]| {
        attention.iter().any(|attention| {
            matches!(
                attention,
                Attention::Parked { name, code, .. }
                    if *name == case.name() && *code == ReasonCode::VaultTransitionWithheld
            )
        })
    };
    assert!(parked(roll_up(&host).attention()));
    let doctor = host.doctor_registry(&DoctorRegistryParams::new());
    assert!(parked(doctor.roll_up.attention()), "{doctor:?}");
}

/// **Status and doctor report a pending record without an attach**: its
/// builds, direction, offline marker and whether consent stands, and the
/// registration named as wanting attention.
#[test]
fn status_and_doctor_report_a_pending_transition_without_an_attach() {
    let case = Case::new("transition-status");
    let name = case.name();
    case.arrange(|record| {
        record.activated = Some(OLD.to_string());
        record.pending = Some(Pending {
            offline: true,
            ..pending(
                OLD,
                THIS,
                Some(Consent {
                    target: THIS.to_string(),
                    root_identity: case.root_identity(),
                    discard: "d".to_string(),
                }),
            )
        });
    });
    let (host, _) = case.host(THIS);
    let status = super::status::status_of(&host, &name);
    assert_eq!(status.published, norn_wire::Published::state(TrustState::Unattached));
    assert_eq!(
        status.transition,
        Some(norn_wire::VaultTransition::new(
            Some(OLD.to_string()),
            Some(norn_wire::PendingTransition::new(
                Some(OLD.to_string()),
                THIS,
                Direction::Upgrade,
                true,
                true,
            )),
        ))
    );
    let wanted = Attention::transition_pending(name.clone(), THIS, true);
    assert!(roll_up(&host).attention().contains(&wanted));
    let doctor = host.doctor_registry(&DoctorRegistryParams::new());
    assert!(doctor.roll_up.attention().contains(&wanted), "{doctor:?}");
    assert!(doctor.machine.is_empty());
    assert_eq!(host.ops().guard_cost(), CheckCost::default(), "nothing attached");
}

/// **A registration edit is admitted over a transition park**, refreshing
/// the record's fields and voiding its consent; **an unregistration removes
/// the record**.
#[test]
fn an_edit_over_a_park_voids_consent_and_an_unregistration_forgets_the_record() {
    let case = Case::new("transition-edit");
    let name = case.name();
    fs::write(case.f.vault().join(".norn/config.toml"), "engine = 3\n").unwrap();
    case.arrange(|record| {
        record.activated = Some(OLD.to_string());
        record.pending = Some(pending(
            OLD,
            THIS,
            Some(Consent {
                target: THIS.to_string(),
                root_identity: case.root_identity(),
                discard: "d".to_string(),
            }),
        ));
    });
    let (host, _) = case.host(THIS);
    withheld(&host, &name);
    at_rest(&host, &name);
    let edited = host
        .vault_set(
            &VaultSetParams::new(name.clone())
                .with_poll_backend(VaultChange::set(norn_config::registry::PollBackend::Poll)),
        )
        .expect("an edit is admitted over a transition park");
    assert_eq!(
        edited.registration.poll_backend,
        Some(norn_config::registry::PollBackend::Poll)
    );
    let record = case.record().unwrap();
    assert_eq!(
        record.poll_backend,
        Some(norn_config::registry::PollBackend::Poll)
    );
    assert_eq!(record.pending.and_then(|pending| pending.consent), None);

    wait_until("the unregistration", lifecycle_budget(), || {
        match host.vault_unregister(&norn_wire::UnregisterParams::new(name.clone())) {
            Err(refusal) if refusal.code() == &ReasonCode::HostEntryHeld => {
                Observed::Pending("the entry is held".to_string())
            }
            answer => Observed::Met(answer),
        }
    })
    .unwrap()
    .expect("an unregistration is admitted over a transition park");
    assert_eq!(case.record(), None);
}

/// What the case's registration is, judged by this build's own check: the
/// registration a reviewed report describes, with the identity its root
/// answered with.
fn described(case: &Case) -> norn_wire::TransitionRegistration {
    let mut cost = CheckCost::default();
    let (check, identity) =
        crate::compatibility::judge_registration(&case.dirs, &case.f.registration(), &mut cost);
    norn_wire::TransitionRegistration::of(
        &check,
        identity.map(|identity| {
            norn_wire::RootIdentity::from_device_and_inode(identity.dev, identity.ino)
        }),
    )
}

fn request(registrations: Vec<norn_wire::TransitionRegistration>) -> norn_wire::TransitionRequest {
    norn_wire::TransitionRequest::new(NEWER, registrations)
}

/// **A serving host prepares from its own build, the build installed,
/// whatever the record's `activated` says**: the receipt names the previous
/// build and the direction, the pending record is written with `activated`
/// kept, and nothing attaches.
#[test]
fn a_serving_host_prepares_from_its_own_build() {
    let case = Case::new("prepare-serving");
    let name = case.name();
    let (host, _) = case.host(THIS);

    let receipt = host.transition_prepare(&request(vec![described(&case)])).unwrap();
    let record = &receipt.records[0];
    assert_eq!(record.previous.as_deref(), Some(THIS), "the host's own build");
    assert_eq!(record.direction, Direction::Upgrade);
    assert!(!record.offline && !record.consent);
    let written = case.record().unwrap();
    assert_eq!(written.activated, None);
    let pending = written.pending.unwrap();
    assert_eq!(pending.previous.as_deref(), Some(THIS));
    assert_eq!(pending.target, NEWER);
    assert_eq!(pending.class, Compatibility::LosslessWork);
    assert!(!case.derived().join(STORE_FILE).exists(), "nothing attached");

    norn_config::transitions::mutate(&case.dirs, |ledger| {
        ledger.get_mut(&name).unwrap().activated = Some(NEWER.to_string());
        Ok(())
    })
    .unwrap();
    let mut downgrade = request(vec![described(&case)]);
    downgrade.target = OLD.to_string();
    let receipt = host.transition_prepare(&downgrade).unwrap();
    assert_eq!(receipt.records[0].previous.as_deref(), Some(THIS));
    assert_eq!(receipt.records[0].direction, Direction::Downgrade);
    let written = case.record().unwrap();
    assert_eq!(written.activated.as_deref(), Some(NEWER), "activated is kept");
    assert_eq!(written.pending.unwrap().target, OLD);
}

/// **The stopped-host step knows no answering build**: a record with no
/// `activated` is prepared from an unknown build, in an unknown direction,
/// and one with an `activated` from that build.
#[test]
fn the_stopped_step_prepares_from_the_recorded_build_or_an_unknown_one() {
    let case = Case::new("prepare-stopped");
    let ledger = crate::transition::HostLedger::new(case.dirs.clone(), Arc::default());
    let receipt = crate::transition::prepare(
        &ledger,
        &[case.f.registration()],
        None,
        &request(vec![described(&case)]),
    )
    .unwrap();
    assert_eq!(receipt.records[0].previous, None);
    assert_eq!(receipt.records[0].direction, Direction::Unknown);
    let pending = case.record().unwrap().pending.unwrap();
    assert_eq!(pending.previous, None);
    assert_eq!(pending.direction, Direction::Unknown);

    case.arrange(|record| record.activated = Some(OLD.to_string()));
    let receipt = crate::transition::prepare(
        &ledger,
        &[case.f.registration()],
        None,
        &request(vec![described(&case)]),
    )
    .unwrap();
    assert_eq!(receipt.records[0].previous.as_deref(), Some(OLD));
    assert_eq!(receipt.records[0].direction, Direction::Upgrade);
}

/// **Running preparation again with the same request writes the same
/// records**, and, the bytes being equal, writes nothing at all.
#[test]
fn an_identical_rerun_writes_identical_records() {
    let case = Case::new("prepare-rerun");
    let (host, _) = case.host(THIS);
    let asked = request(vec![described(&case)]);
    let first = host.transition_prepare(&asked).unwrap();
    let written = case.ledger_file().unwrap();
    let again = host.transition_prepare(&asked).unwrap();
    assert_eq!(again, first);
    assert_eq!(case.ledger_file(), Some(written), "the same bytes, at the same inode");
}

/// **Each registration is revalidated, and nothing is written for any when
/// one refuses**: an unregistered name is `host/unknown-vault`, other fields
/// `host/registration-changed`, and another root identity
/// `vault/root-changed`.
#[test]
fn revalidation_refuses_whole_requests_in_the_registration_codes() {
    let case = Case::new("prepare-revalidate");
    let (host, _) = case.host(THIS);
    let good = described(&case);

    let mut unregistered = good.clone();
    unregistered.name = VaultName::new("gone").unwrap();
    let mut changed = good.clone();
    changed.poll_backend = Some(norn_config::registry::PollBackend::Poll);
    let mut moved = good.clone();
    moved.root_identity = Some(norn_wire::RootIdentity::from_device_and_inode(1, 1));
    for (why, refused, code) in [
        ("unregistered", unregistered, ReasonCode::HostUnknownVault),
        ("changed", changed, ReasonCode::HostRegistrationChanged),
        ("moved", moved, ReasonCode::VaultRootChanged),
    ] {
        // The good registration first, so a partial write would show.
        let refusal = host
            .transition_prepare(&request(vec![good.clone(), refused]))
            .unwrap_err();
        assert_eq!(refusal.code(), &code, "{why}: {refusal:?}");
        assert_eq!(case.ledger_file(), None, "{why}: nothing was written");
    }
}

/// **An unavailable root on a downgrade or an unknown transition needs
/// approval**, which the host decides from the record: without it nothing is
/// written and the vault is named under `host/transition-unapproved`; with
/// it the record is marked offline. An upgrade marks it without approval.
#[test]
fn an_offline_root_needs_approval_only_where_the_direction_is_not_an_upgrade() {
    let case = Case::new("prepare-offline");
    let name = case.name();
    let described = described(&case);
    case.arrange(|record| record.activated = Some(NEWER.to_string()));
    fs::rename(case.f.vault(), case.f.root.join("away")).unwrap();
    let before = case.ledger_file().unwrap();
    let mut downgrade = request(vec![described.clone()]);
    downgrade.target = OLD.to_string();
    let (host, _) = case.host(THIS);

    let refusal = host.transition_prepare(&downgrade).unwrap_err();
    assert_eq!(refusal.code(), &ReasonCode::HostTransitionUnapproved);
    assert_eq!(
        refusal.detail(),
        &ErrorDetail::transition_unapproved(vec![name.clone()])
    );
    assert_eq!(case.ledger_file(), Some(before));

    downgrade.registrations[0].allow_offline = true;
    let receipt = host.transition_prepare(&downgrade).unwrap();
    assert!(receipt.records[0].offline);
    assert!(case.record().unwrap().pending.unwrap().offline);

    norn_config::transitions::mutate(&case.dirs, |ledger| {
        ledger.get_mut(&name).unwrap().activated = Some(OLD.to_string());
        Ok(())
    })
    .unwrap();
    let receipt = host.transition_prepare(&request(vec![described])).unwrap();
    assert_eq!(receipt.records[0].direction, Direction::Upgrade);
    assert!(receipt.records[0].offline, "an upgrade marks it unapproved");
}

/// **End to end with the guard**: a discard prepared with consent by a host
/// of the old build is left intact by that host's own attach, and a host of
/// the target build then attaches and proceeds, consuming the record.
#[test]
fn prepared_consent_lets_the_target_build_proceed_and_the_old_build_leaves_it() {
    let case = Case::new("prepare-consent");
    let name = case.name();
    case.foreign_sidecar();
    case.arrange(|record| record.activated = Some(OLD.to_string()));
    // The target's own check, as its reviewed report described it.
    let mut asked = described(&case);
    assert_eq!(asked.class, Compatibility::EmbeddingsDiscarded);
    asked.regeneration_approved = true;
    let mut prepared = request(vec![asked]);
    prepared.target = THIS.to_string();
    {
        let (old, _) = case.host(OLD);
        let receipt = old.transition_prepare(&prepared).unwrap();
        assert_eq!(receipt.records[0].previous.as_deref(), Some(OLD));
        assert_eq!(receipt.records[0].direction, Direction::Upgrade);
        assert!(receipt.records[0].consent);
        let pending = case.record().unwrap().pending;
        ready(&old, &name);
        assert_eq!(case.record().unwrap().pending, pending, "the old build kept it");
        assert_eq!(case.record().unwrap().activated.as_deref(), Some(OLD));
    }
    // The old build embeds with another model than the target does.
    case.foreign_sidecar();
    let (host, _) = case.host(THIS);
    ready(&host, &name);
    let record = case.record().unwrap();
    assert_eq!(record.activated.as_deref(), Some(THIS));
    assert_eq!(record.pending, None, "the target consumed its record");
}

/// **The build serving when a record is prepared for its successor leaves
/// that record**: preparation names the answering host's build as the
/// previous one, so that build's own attach keeps the pending record even
/// where the record says an older build activated the registration.
#[test]
fn the_serving_build_keeps_a_record_prepared_for_its_successor() {
    let case = Case::new("prepare-successor");
    let name = case.name();
    case.arrange(|record| record.activated = Some(OLD.to_string()));
    let (host, _) = case.host(THIS);
    let mut asked = described(&case);
    asked.regeneration_approved = true;
    let receipt = host.transition_prepare(&request(vec![asked])).unwrap();
    let pending = case.record().unwrap().pending;
    assert!(pending.is_some());
    ready(&host, &name);
    assert_eq!(case.record().unwrap().pending, pending, "the serving build kept it");
    assert_eq!(receipt.records[0].previous.as_deref(), Some(THIS));
}

/// **End to end across a successor**: a discard prepared with consent for a
/// newer build by the host serving now survives that host's attach, and the
/// newer build then attaches and proceeds.
#[test]
fn a_successor_proceeds_on_consent_its_predecessor_prepared() {
    let case = Case::new("prepare-successor-consent");
    let name = case.name();
    case.foreign_sidecar();
    let mut asked = described(&case);
    assert_eq!(asked.class, Compatibility::EmbeddingsDiscarded);
    asked.regeneration_approved = true;
    case.arrange(|record| record.activated = Some(OLD.to_string()));
    {
        let (host, _) = case.host(THIS);
        let receipt = host.transition_prepare(&request(vec![asked])).unwrap();
        assert!(receipt.records[0].consent);
        // This build's own attach discards nothing, so it is not withheld.
        fs::remove_file(case.derived().join(SIDECAR_FILE)).unwrap();
        ready(&host, &name);
        assert_eq!(case.record().unwrap().activated.as_deref(), Some(THIS));
    }
    // The serving build embeds with another model than the target does.
    case.foreign_sidecar();
    let (newer, _) = case.host(NEWER);
    ready(&newer, &name);
    let record = case.record().unwrap();
    assert_eq!(record.activated.as_deref(), Some(NEWER));
    assert_eq!(record.pending, None, "the target consumed its record");
}

/// **An unregistration keeping the derived state keeps the activated
/// build**: registering the name again under the same build runs no guard,
/// so a model change the guard would withhold attaches as it always has.
#[test]
fn a_reregistration_after_keeping_state_runs_no_guard() {
    let case = Case::new("transition-keep-state");
    let name = case.name();
    {
        let (host, _) = case.host(THIS);
        ready(&host, &name);
        wait_until("the unregistration", lifecycle_budget(), || {
            match host
                .vault_unregister(&norn_wire::UnregisterParams::new(name.clone()).keeping_state())
            {
                Err(refusal) if refusal.code() == &ReasonCode::HostEntryHeld => {
                    Observed::Pending("the entry is held".to_string())
                }
                answer => Observed::Met(answer),
            }
        })
        .unwrap()
        .expect("the unregistration keeping state");
    }
    assert_eq!(
        case.record().and_then(|record| record.activated).as_deref(),
        Some(THIS)
    );
    case.foreign_sidecar();
    let (host, _) = case.host(THIS);
    ready(&host, &name);
    assert_eq!(host.ops().guard_cost(), CheckCost::default());
}
