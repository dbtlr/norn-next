//! Early reads of the canonical store a from-zero build fills, over the public
//! Host path, held at the build's own step boundaries.
//!
//! In publication-order tests, the read deadline must cover the combined
//! waits before admission. `BUDGET.dominating(n)` adds one spare wait to
//! those n waits. A shorter deadline can drop the target before the build
//! resumes. Expiry tests keep their own deadlines.

#[path = "../support/accepted_roots.rs"]
mod accepted_roots;
use accepted_roots::AcceptedRoots;

use norn_config::{ConfigDirs, registry::VaultRoot};
use norn_host::{
    Host, LifecyclePolicy, LoadingBoundary, LoadingProbe, ProductionEntryOps, ProductionPolicy,
    Registration, RegistryRead,
};
use norn_store::Step;
use norn_testkit::{
    isolation::{self, Lease},
    scratch::Scratch,
    wait::{Budget, Convergence, Observed, wait_until},
};
use norn_wire::{
    ApplyMode, AuthoredValue, Column, CountParams, DescribeParams, DocumentPath, FieldChange,
    FindParams, FindingKind, GetParams, Predicate, ReasonCode, ResolutionTarget, SearchParams,
    SetParams, TrustState, ValidateParams, VaultAddress, VaultName, WriteTarget,
};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

const BUDGET: Budget = Budget::new(Duration::from_secs(20), Duration::from_millis(100));
/// The markdown documents the fixture writes.
const DOCUMENTS: u64 = 13;

type Answer<R, W> = Result<norn_host::Answered<R, W>, norn_wire::ErrorEnvelope>;
type GetAnswer = Answer<norn_wire::GetReport, norn_store::GetWork>;
type FindAnswer = Answer<norn_wire::FindReport, norn_store::FindWork>;

#[derive(Default)]
struct ProbeState {
    next: VecDeque<LoadingBoundary>,
    current: Option<LoadingBoundary>,
    released: bool,
    stop: bool,
    seen: Vec<LoadingBoundary>,
    /// Disposable-store paths met under the derived directory at any boundary.
    loading_paths: Vec<PathBuf>,
}

/// Holds construction at each boundary of its queue in turn until released,
/// and checks the derived directory for disposable stores at every boundary.
///
/// A build walks nothing until its watcher has received every change made
/// before its authority was captured. A report of the fixture's own writes
/// that arrived during a hold would be a fact the held build cannot take in,
/// and a read waits for such a fact until its bound refuses it.
struct Probe {
    state: Mutex<ProbeState>,
    moved: Condvar,
    derived: Option<PathBuf>,
    accepted: AcceptedRoots,
}

impl Probe {
    fn new(points: impl IntoIterator<Item = LoadingBoundary>) -> Arc<Self> {
        Self::watching(points, None)
    }
    fn watching(
        points: impl IntoIterator<Item = LoadingBoundary>,
        derived: Option<PathBuf>,
    ) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(ProbeState {
                next: points.into_iter().collect(),
                ..ProbeState::default()
            }),
            moved: Condvar::new(),
            derived,
            accepted: AcceptedRoots::new(PathBuf::new()),
        })
    }
    fn change(&self, paths: &[&str], change: impl FnOnce()) {
        self.accepted
            .change(&paths.iter().map(PathBuf::from).collect::<Vec<_>>(), change);
    }
    fn wait(&self, point: LoadingBoundary) {
        wait_until("construction boundary", BUDGET, || {
            let state = self.state.lock().unwrap();
            if state.current == Some(point) {
                Observed::Met(())
            } else {
                Observed::pending(format!("expected {point:?}, current {:?}", state.current))
            }
        })
        .unwrap();
    }
    fn release(&self) {
        self.state.lock().unwrap().released = true;
        self.moved.notify_all();
    }
    fn finish(&self) {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).stop = true;
        self.moved.notify_all();
    }
    fn seen(&self) -> Vec<LoadingBoundary> {
        self.state.lock().unwrap().seen.clone()
    }
    fn loading_paths(&self) -> Vec<PathBuf> {
        self.state.lock().unwrap().loading_paths.clone()
    }
}

impl LoadingProbe for Probe {
    fn authority(&self, authority: &norn_fs::watch::BuildAuthority) {
        self.accepted.keep(authority);
    }
    fn at(&self, boundary: LoadingBoundary) {
        if boundary == LoadingBoundary::AuthorityCaptured {
            self.accepted.settle();
        }
        let loading = self.derived.as_ref().map(|derived| {
            std::fs::read_dir(derived)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.to_string_lossy().contains(".loading"))
                .collect::<Vec<_>>()
        });
        let mut state = self.state.lock().unwrap();
        state.seen.push(boundary);
        state.loading_paths.extend(loading.into_iter().flatten());
        if state.stop || state.next.front() != Some(&boundary) {
            return;
        }
        state.next.pop_front();
        state.current = Some(boundary);
        state.released = false;
        self.moved.notify_all();
        let (mut state, timeout) = self
            .moved
            .wait_timeout_while(state, Duration::from_secs(60), |s| !s.released && !s.stop)
            .unwrap();
        state.current = None;
        assert!(
            !timeout.timed_out(),
            "construction boundary {boundary:?} was never released"
        );
    }
}

/// Construction boundaries to one probe, read boundaries to another.
struct SplitProbe {
    construction: Arc<Probe>,
    reads: Arc<Probe>,
}
impl LoadingProbe for SplitProbe {
    fn authority(&self, authority: &norn_fs::watch::BuildAuthority) {
        self.construction.authority(authority);
    }
    fn at(&self, boundary: LoadingBoundary) {
        match boundary {
            LoadingBoundary::QueryEstablished | LoadingBoundary::QueryBuilt => {
                self.reads.at(boundary)
            }
            _ => self.construction.at(boundary),
        }
    }
}

struct Release<'a>(&'a Probe);
impl Drop for Release<'_> {
    fn drop(&mut self) {
        self.0.finish();
    }
}

struct Fixture {
    scratch: Scratch,
    root: PathBuf,
    dirs: ConfigDirs,
    _watcher: Lease,
}

impl Fixture {
    fn new(label: &str) -> Self {
        Self::with_schema(label, "version: 1\nfields:\n  rank: { type: number }\n")
    }
    fn with_schema(label: &str, schema: &str) -> Self {
        let scratch = Scratch::under(Path::new(env!("CARGO_TARGET_TMPDIR")), label).unwrap();
        let root = scratch.join("vault");
        std::fs::create_dir_all(root.join(".norn")).unwrap();
        std::fs::write(root.join(".norn/schema.yaml"), schema).unwrap();
        for n in 0..12 {
            std::fs::write(
                root.join(format!("doc{n:02}.md")),
                format!(
                    "---\nrank: {n}\n---\n# Title {n}\nBody {n} #group{} [[doc{:02}]].\n",
                    n % 2,
                    (n + 1) % 12
                ),
            )
            .unwrap();
        }
        std::fs::write(
            root.join("first.md"),
            "---\nrank: nope\ntags: [one, two]\n---\n# First\n\
             [[doc01#Missing]] [[absent]] [[asset.png]]\nText ^block\n",
        )
        .unwrap();
        std::fs::write(root.join("asset.png"), "file").unwrap();
        let dirs = ConfigDirs::new(scratch.join("config"), scratch.join("data")).unwrap();
        let watcher = Lease::hold(
            isolation::REAL_WATCHER,
            isolation::acquisition_budget(BUDGET),
        );
        Self {
            scratch,
            root,
            dirs,
            _watcher: watcher,
        }
    }
    /// Write `bytes` at `relative` under the vault, making its directories.
    fn add(&self, relative: &str, bytes: impl AsRef<[u8]>) {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    fn derived(&self) -> PathBuf {
        self.dirs.derived_dir(&name())
    }
    fn store_path(&self) -> PathBuf {
        self.derived().join("store.sqlite3")
    }
    fn ops(&self, probe: Arc<dyn LoadingProbe>) -> ProductionEntryOps {
        ProductionEntryOps::new(self.dirs.clone(), ProductionPolicy::new(2, 2).unwrap())
            .with_loading_probe(probe)
    }
    fn host(&self, probe: Arc<dyn LoadingProbe>) -> Host<ProductionEntryOps> {
        self.host_bound(probe, norn_host::READ_SETTLE_BOUND)
    }
    fn host_bound(
        &self,
        probe: Arc<dyn LoadingProbe>,
        bound: Duration,
    ) -> Host<ProductionEntryOps> {
        self.host_over(self.ops(probe), bound)
    }
    fn host_over(&self, ops: ProductionEntryOps, bound: Duration) -> Host<ProductionEntryOps> {
        self.host_ticking(ops, bound, Duration::from_millis(25))
    }
    /// A host whose dispatcher ticks every `tick`. A read bounded to zero
    /// takes the entry gate with one try, so a case making one keeps the
    /// dispatcher off the gate by ticking it rarely.
    fn host_ticking(
        &self,
        ops: ProductionEntryOps,
        bound: Duration,
        tick: Duration,
    ) -> Host<ProductionEntryOps> {
        // FSEvents can deliver the fixture's writes after the host attaches.
        norn_fs::watch::settle_prior_changes(self.scratch.root(), BUDGET.work()).unwrap();
        self.host_unsettled(ops, bound, tick)
    }
    fn host_unsettled(
        &self,
        ops: ProductionEntryOps,
        bound: Duration,
        tick: Duration,
    ) -> Host<ProductionEntryOps> {
        crate::attach::register(
            &self.dirs,
            &[Registration::new(
                name(),
                VaultRoot::new(&self.root).unwrap(),
            )],
        );
        Host::new(
            RegistryRead::from_entries([Registration::new(
                name(),
                VaultRoot::new(&self.root).unwrap(),
            )]),
            ops,
            LifecyclePolicy {
                idle_after: Duration::from_secs(7200),
                worker_slots: 1,
                watch_poll_interval: tick,
                read_settle_bound: bound,
                background_threads: norn_host::BACKGROUND_THREADS,
                background_turn_budget: norn_host::BACKGROUND_TURN_BUDGET,
            },
        )
        .unwrap()
    }
}

fn name() -> VaultName {
    VaultName::new("notes").unwrap()
}
fn address() -> VaultAddress {
    VaultAddress::name(name())
}
fn get(target: &str) -> GetParams {
    GetParams::new(address(), ResolutionTarget::new(target).unwrap())
}
fn find() -> FindParams {
    FindParams::new(address()).with_columns([Column::path(), Column::fields()])
}
fn ranked(rank: &str) -> FindParams {
    find().with_predicates([Predicate::equal_to("rank", rank)])
}
/// A Find whose part names a key the schema does not declare.
fn unknown_key() -> FindParams {
    find().with_predicates([Predicate::equal_to("unknown", "x")])
}
fn target(text: &str) -> ResolutionTarget {
    ResolutionTarget::new(text).unwrap()
}
fn ready(host: &Host<ProductionEntryOps>) {
    ready_within(host, BUDGET);
}
fn ready_within(host: &Host<ProductionEntryOps>, budget: Budget) {
    wait_until("canonical Ready", budget, || match host.state(&name()) {
        Ok(TrustState::Ready) => Observed::Met(()),
        reading => Observed::pending(format!("{reading:?}")),
    })
    .unwrap();
}
fn waits(host: &Host<ProductionEntryOps>, at_least: u64) {
    wait_until("public caller waiting for construction", BUDGET, || {
        let seen = host.read_evidence().settle_waits;
        if seen >= at_least {
            Observed::Met(())
        } else {
            Observed::pending(format!("{seen} < {at_least}"))
        }
    })
    .unwrap();
}
/// Wait until waiting Gets have queued exactly `count` targets for pull-ahead.
#[track_caller]
fn joined(host: &Host<ProductionEntryOps>, count: u64) {
    wait_until("interests joined", BUDGET, || {
        let seen = host.read_evidence().pull_ahead_requests;
        if seen == count {
            Observed::Met(())
        } else {
            Observed::pending(format!("{seen} != {count}"))
        }
    })
    .unwrap();
}
/// Assert that an early read answered, naming its refusal, what the build's
/// watcher authority holds, and any watcher report that reached a changed root
/// after the probe's change settled.
fn assert_answered<T>(answer: Result<T, norn_wire::ErrorEnvelope>, probe: &Probe) {
    if let Err(refusal) = answer {
        panic!(
            "the early read refused: {refusal:?}; {}; {}",
            probe.accepted.held(),
            probe.accepted.late_reports()
        );
    }
}
fn spawn_get<'scope>(
    scope: &'scope std::thread::Scope<'scope, '_>,
    host: &'scope Host<ProductionEntryOps>,
    params: GetParams,
) -> mpsc::Receiver<GetAnswer> {
    let (send, receive) = mpsc::sync_channel(1);
    scope.spawn(move || {
        let _ = send.send(host.get(&params));
    });
    receive
}
/// A missing admission must fail at the test's wait while the build is held.
#[track_caller]
fn get_while_held<'scope>(
    scope: &'scope std::thread::Scope<'scope, '_>,
    host: &'scope Host<ProductionEntryOps>,
    params: GetParams,
) -> GetAnswer {
    spawn_get(scope, host, params)
        .recv_timeout(BUDGET.work())
        .expect("Get to answer before the build is released")
}
fn spawn_find<'scope>(
    scope: &'scope std::thread::Scope<'scope, '_>,
    host: &'scope Host<ProductionEntryOps>,
    params: FindParams,
) -> mpsc::Receiver<FindAnswer> {
    let (send, receive) = mpsc::sync_channel(1);
    scope.spawn(move || {
        let _ = send.send(host.find(&params));
    });
    receive
}
fn warming(trust: &TrustState) -> bool {
    matches!(trust, TrustState::Warming { .. })
}
macro_rules! json {
    ($value:expr) => {
        serde_json::to_value($value).unwrap()
    };
}

/// A Ready answer as a build that has not judged relations renders it: every
/// link's targets and health, and every findings column, read as loading.
fn relations_loading(mut value: serde_json::Value) -> serde_json::Value {
    match &mut value {
        serde_json::Value::Object(object) => {
            if object.contains_key("health") && object.contains_key("targets") {
                object.insert("targets".into(), serde_json::Value::Null);
                object.insert("health".into(), "loading".into());
            }
            for (key, child) in object.iter_mut() {
                if key == "findings" && child.get("state").is_some() {
                    *child = serde_json::json!({"state": "unknown", "reason": "loading"});
                } else {
                    *child = relations_loading(child.take());
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                *item = relations_loading(item.take());
            }
        }
        _ => {}
    }
    value
}

/// The refusal of a capability not yet admitted, or one past its deadline.
fn assert_still_indexing(error: &norn_wire::ErrorEnvelope) {
    assert_eq!(error.code(), &ReasonCode::HostEntryNotReady, "{error:?}");
    assert_eq!(error.message(), "this vault is still being indexed");
    let detail = json!(error.detail()).to_string();
    assert!(
        detail.contains("warming") && detail.contains("healing"),
        "{detail}"
    );
}

/// The order the attach opens a store over `vault` under: the one the root
/// proves. An open under the other one would rebuild the store it is reading.
fn proven_order(vault: &Path) -> norn_store::StoredPathOrder {
    norn_host::stored_path_order(
        norn_fs::PathNormalizer::detect(vault)
            .expect("detect the vault's case behaviour")
            .case_sensitivity(),
    )
}

/// The store a host attaching `fixture`'s tree with no early reader derives,
/// projected for comparison.
fn from_scratch(fixture: &Fixture, label: &str) -> norn_testkit::equivalence::StoreProjection {
    let dirs = ConfigDirs::new(
        fixture.scratch.join(format!("{label}-config")),
        fixture.scratch.join(format!("{label}-data")),
    )
    .unwrap();
    let path = dirs.derived_dir(&name()).join("store.sqlite3");
    {
        let reference = Host::new(
            RegistryRead::from_entries([Registration::new(
                name(),
                VaultRoot::new(&fixture.root).unwrap(),
            )]),
            ProductionEntryOps::new(dirs, ProductionPolicy::new(2, 2).unwrap()),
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
        let _demand = reference.demand(&name()).unwrap();
        ready(&reference);
    }
    project(&path, &fixture.root)
}

fn project(path: &Path, root: &Path) -> norn_testkit::equivalence::StoreProjection {
    let mut store =
        norn_store::Store::open(path, proven_order(root), norn_host::DERIVATION_VERSION).unwrap();
    norn_testkit::equivalence::assert_operationally_valid(&mut store, "a finished store");
    norn_testkit::equivalence::StoreProjection::read(&mut store).unwrap()
}

/// Make every page of every table and index unreadable, the way a corrupt
/// file is: the write-ahead log is folded into the database first, so the file
/// holds every page, and then each page's type byte is overwritten with one no
/// b-tree page carries. The schema page stands, so the file still opens.
fn damage_every_table(database: &Path) {
    let (pages, page_size) = match norn_db::connect(database).expect("connecting to the store") {
        norn_db::Attempt::Connected(connection) => {
            connection
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
                .expect("fold the log into the database");
            let page_size: u64 = connection
                .query_row("PRAGMA page_size", [], |row| row.get(0))
                .expect("the page size");
            let mut statement = connection
                .prepare(
                    "SELECT pageno FROM dbstat WHERE name IN \
                     (SELECT name FROM sqlite_schema WHERE tbl_name NOT LIKE 'sqlite_%')",
                )
                .expect("the pages of the documents table");
            let pages: Vec<u64> = statement
                .query_map([], |row| row.get(0))
                .expect("read the pages")
                .collect::<Result<_, _>>()
                .expect("a page number");
            (pages, page_size)
        }
        norn_db::Attempt::Unreadable { detail } => panic!("the store is unreadable: {detail}"),
    };
    assert!(!pages.is_empty() && !pages.contains(&1), "{pages:?}");
    let mut bytes = std::fs::read(database).expect("read the database file");
    for page in pages {
        let at = usize::try_from((page - 1) * page_size).expect("an offset in memory");
        bytes[at] = 0x00;
    }
    std::fs::write(database, bytes).expect("write the damaged database");
}

/// Contract item 25, second half.
///
/// The host's read bound equals the combined budgets of the three waits
/// that the read can span. The assertions check publication order.
#[test]
fn an_open_time_rebuild_refuses_before_its_construction_begins_and_waits_after() {
    let fixture = Fixture::new("early-open-time-rebuild");
    // A store left under construction: the next open rebuilds it from zero.
    let seed = norn_store::Store::open(
        fixture.store_path(),
        proven_order(&fixture.root),
        norn_host::DERIVATION_VERSION,
    )
    .unwrap();
    assert!(seed.under_construction());
    drop(seed);
    let probe = Probe::new([
        LoadingBoundary::AuthorityCaptured,
        LoadingBoundary::CanonicalPage,
        LoadingBoundary::StepComplete(Step::Structure),
    ]);
    let host = fixture.host_bound(probe.clone(), BUDGET.work() * 3);
    std::thread::scope(|scope| {
        let _release = Release(&probe);
        let _demand = host.demand(&name()).unwrap();
        probe.wait(LoadingBoundary::AuthorityCaptured);
        let began = Instant::now();
        let refused = host.get(&get("first")).unwrap_err();
        assert_eq!(refused.code(), &ReasonCode::HostEntryNotReady);
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "it refused at once"
        );
        assert_eq!(host.read_evidence().settle_waits, 0);
        probe.release();
        probe.wait(LoadingBoundary::CanonicalPage);
        let waiting = spawn_get(scope, &host, get("first"));
        waits(&host, 1);
        probe.release();
        // Held short of Ready, so the waiting read answers from the build.
        probe.wait(LoadingBoundary::StepComplete(Step::Structure));
        let answered = waiting.recv_timeout(BUDGET.work()).unwrap().unwrap();
        assert!(warming(&answered.answer.reading.trust));
        probe.release();
    });
    ready(&host);
}

/// Holds the first early read at its established snapshot, keeping its
/// interest in its target live, and lets every later read through.
#[derive(Default)]
struct FirstRead {
    /// Whether the first read is held, and whether it was let go.
    state: Mutex<(bool, bool)>,
    moved: Condvar,
}
impl FirstRead {
    fn wait(&self) {
        wait_until("the first early read established", BUDGET, || {
            if self.state.lock().unwrap().0 {
                Observed::Met(())
            } else {
                Observed::pending("no early read established")
            }
        })
        .unwrap();
    }
    fn release(&self) {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).1 = true;
        self.moved.notify_all();
    }
    fn established(&self) {
        let mut state = self.state.lock().unwrap();
        if state.0 {
            return;
        }
        state.0 = true;
        self.moved.notify_all();
        let (_released, timeout) = self
            .moved
            .wait_timeout_while(state, Duration::from_secs(60), |state| !state.1)
            .unwrap();
        assert!(!timeout.timed_out(), "the first read was never released");
    }
}
struct ReleaseFirstRead<'a>(&'a FirstRead);
impl Drop for ReleaseFirstRead<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}
struct FirstReadProbe {
    construction: Arc<Probe>,
    read: Arc<FirstRead>,
}
impl LoadingProbe for FirstReadProbe {
    fn authority(&self, authority: &norn_fs::watch::BuildAuthority) {
        self.construction.authority(authority);
    }
    fn at(&self, boundary: LoadingBoundary) {
        match boundary {
            LoadingBoundary::QueryEstablished => self.read.established(),
            LoadingBoundary::QueryBuilt => {}
            _ => self.construction.at(boundary),
        }
    }
}

/// **A list of targets is admitted only when every one of them is**: it waits
/// for vault-wide Structure even while the build has published one of its
/// targets ready, and then answers each as Ready does but for its loading
/// parts.
#[test]
fn a_list_of_targets_waits_until_every_target_is_admitted() {
    let fixture = Fixture::new("early-several-targets");
    let probe = Probe::new([
        LoadingBoundary::StepComplete(Step::Names),
        LoadingBoundary::CanonicalPage,
        LoadingBoundary::RequestsDrained,
        LoadingBoundary::StepComplete(Step::Structure),
    ]);
    // The list spans the callers queuing, the drain, the single Get,
    // Structure and finally its own answer.
    let host = fixture.host_bound(probe.clone(), BUDGET.dominating(5).work());
    let several = GetParams::several(address(), ["first", "doc01", "absent"].map(target));
    let early = std::thread::scope(|scope| {
        let _release = Release(&probe);
        let _demand = host.demand(&name()).unwrap();
        probe.wait(LoadingBoundary::StepComplete(Step::Names));
        probe.release();
        probe.wait(LoadingBoundary::CanonicalPage);
        let one = spawn_get(scope, &host, get("first"));
        let listed = spawn_get(scope, &host, several.clone());
        waits(&host, 2);
        probe.release();
        probe.wait(LoadingBoundary::RequestsDrained);
        one.recv_timeout(BUDGET.work()).unwrap().unwrap();
        assert!(
            matches!(listed.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "a list answered while only one of its targets was ready"
        );
        probe.release();
        probe.wait(LoadingBoundary::StepComplete(Step::Structure));
        listed.recv_timeout(BUDGET.work()).unwrap().unwrap()
    });
    assert!(warming(&early.answer.reading.trust));
    ready(&host);
    let settled = host.get(&several).unwrap();
    assert_eq!(early.answer.unsatisfied, settled.answer.unsatisfied);
    assert_eq!(
        json!(&early.answer.report),
        relations_loading(json!(&settled.answer.report))
    );
}

/// Contract item 18: a Get target the build pulled ahead and published ready
/// is withdrawn by a fact that arrives while a live interest holds it.
#[test]
fn a_fact_at_a_ready_target_withdraws_it_and_one_elsewhere_does_not() {
    let fixture = Fixture::new("early-fact-withdraws-ready-target");
    let construction = Probe::new([
        LoadingBoundary::StepComplete(Step::Names),
        LoadingBoundary::CanonicalPage,
        LoadingBoundary::TargetReady,
        LoadingBoundary::StepComplete(Step::Content),
    ]);
    let first = Arc::new(FirstRead::default());
    let ops = fixture.ops(Arc::new(FirstReadProbe {
        construction: construction.clone(),
        read: first.clone(),
    }));
    // The first Get spans queuing, TargetReady and snapshot establishment.
    // The next spans queuing, the stale refusal and its own answer.
    let host = fixture.host_over(ops, BUDGET.dominating(3).work());
    std::thread::scope(|scope| {
        let _release = Release(&construction);
        let _release_read = ReleaseFirstRead(&first);
        let _demand = host.demand(&name()).unwrap();
        construction.wait(LoadingBoundary::StepComplete(Step::Names));
        construction.release();
        construction.wait(LoadingBoundary::CanonicalPage);
        let held = spawn_get(scope, &host, get("/first"));
        waits(&host, 1);
        construction.release();
        // The build holds after publishing the target ready, and the read it
        // admitted holds its interest in that target at its snapshot.
        construction.wait(LoadingBoundary::TargetReady);
        first.wait();
        let admitted = get_while_held(scope, &host, get("/first")).unwrap();
        assert!(
            warming(&admitted.answer.reading.trust),
            "the ready target admits a Get before the content step ends"
        );
        construction.change(&["late.md"], || {
            std::fs::write(fixture.root.join("late.md"), "---\nrank: 40\n---\n# Late\n").unwrap();
        });
        // Rooted reads stay independent even when a backend reports a broad fact.
        let untouched = get_while_held(scope, &host, get("/first")).unwrap();
        for column in ["body", "headings"] {
            assert_eq!(
                json!(&untouched.answer.report)["document"][column],
                json!(&admitted.answer.report)["document"][column]
            );
        }
        construction.release();
        construction.wait(LoadingBoundary::StepComplete(Step::Content));
        let untouched = get_while_held(scope, &host, get("/first")).unwrap();
        for column in ["body", "headings"] {
            assert_eq!(
                json!(&untouched.answer.report)["document"][column],
                json!(&admitted.answer.report)["document"][column]
            );
        }
        construction.change(&["first.md"], || {
            std::fs::write(fixture.root.join("first.md"), "# Changed\n").unwrap();
        });
        let start = host.read_evidence().settle_waits;
        let waiting = spawn_get(scope, &host, get("/first"));
        waits(&host, start + 1);
        first.release();
        // A fact touching the established target rejects its stale result.
        assert_still_indexing(&held.recv_timeout(BUDGET.work()).unwrap().unwrap_err());
        construction.release();
        assert_changed_body_and_heading(waiting.recv_timeout(BUDGET.work()).unwrap());
    });
    ready(&host);
    wait_until("the late document is served", BUDGET, || {
        match host.find(&ranked("40")) {
            Ok(found) if found.answer.report.page.rows.len() == 1 => Observed::Met(()),
            other => Observed::pending(format!("{other:?}")),
        }
    })
    .unwrap();
}

fn assert_changed_body_and_heading(answer: GetAnswer) {
    let report = json!(&answer.unwrap().answer.report);
    assert_eq!(
        report["document"]["body"]["value"]["text"], "# Changed\n",
        "{report}"
    );
    assert_eq!(
        report["document"]["headings"]["value"]["items"][0]["text"], "Changed",
        "{report}"
    );
}

#[test]
fn a_requeued_pulled_ahead_target_waits_for_its_new_structure() {
    let fixture = Fixture::new("requeued-ready-target-structure");
    let construction = Probe::new([
        LoadingBoundary::StepComplete(Step::Names),
        LoadingBoundary::CanonicalPage,
        LoadingBoundary::TargetReady,
        LoadingBoundary::Requeued,
    ]);
    let first = Arc::new(FirstRead::default());
    let ops = fixture.ops(Arc::new(FirstReadProbe {
        construction: construction.clone(),
        read: first.clone(),
    }));
    // The first Get spans queuing, TargetReady and snapshot establishment.
    // The second only waits to queue and receive its new structure.
    let host = fixture.host_over(ops, BUDGET.dominating(3).work());
    std::thread::scope(|scope| {
        let _release = Release(&construction);
        let _release_read = ReleaseFirstRead(&first);
        let _demand = host.demand(&name()).unwrap();
        construction.wait(LoadingBoundary::StepComplete(Step::Names));
        construction.release();
        construction.wait(LoadingBoundary::CanonicalPage);
        let held = spawn_get(scope, &host, get("/first"));
        waits(&host, 1);
        construction.release();
        construction.wait(LoadingBoundary::TargetReady);
        first.wait();
        construction.change(&["first.md"], || {
            std::fs::write(fixture.root.join("first.md"), "# Changed\n").unwrap();
        });
        construction.release();
        construction.wait(LoadingBoundary::Requeued);
        let before = host.read_evidence().settle_waits;
        let second = spawn_get(scope, &host, get("/first"));
        let premature = wait_until(
            "the second Get answers or waits for structure",
            BUDGET,
            || match second.try_recv() {
                Ok(answer) => Observed::Met(Some(answer)),
                Err(mpsc::TryRecvError::Empty) if host.read_evidence().settle_waits > before => {
                    Observed::Met(None)
                }
                Err(mpsc::TryRecvError::Empty) => Observed::pending("Get has not met construction"),
                Err(error) => panic!("second Get disconnected: {error}"),
            },
        )
        .unwrap();
        if let Some(answer) = premature {
            assert_changed_body_and_heading(answer);
            panic!("the target still owes structure at the requeue boundary");
        }
        construction.release();
        assert_changed_body_and_heading(second.recv_timeout(BUDGET.work()).unwrap());
        first.release();
        assert_still_indexing(&held.recv_timeout(BUDGET.work()).unwrap().unwrap_err());
    });
    ready(&host);
}

/// Contract item 18: an overflow withdraws every capability, and Ready follows
/// through the ordinary overflow recovery.
#[test]
fn an_overflow_withdraws_every_capability_and_ready_still_follows() {
    let fixture = Fixture::new("early-overflow");
    std::fs::create_dir(fixture.root.join("overflow")).unwrap();
    let probe = Probe::new([LoadingBoundary::StepComplete(Step::Structure)]);
    let host = fixture.host_over(
        ProductionEntryOps::new(
            fixture.dirs.clone(),
            ProductionPolicy::new(128, 128).unwrap(),
        )
        .with_loading_probe(probe.clone()),
        norn_host::READ_SETTLE_BOUND,
    );
    std::thread::scope(|_| {
        let _release = Release(&probe);
        let _demand = host.demand(&name()).unwrap();
        probe.wait(LoadingBoundary::StepComplete(Step::Structure));
        assert_answered(host.get(&get("first")), &probe);
        // The watcher's authored cardinality boundary, not a timing load.
        for index in 0..=norn_fs::watch::DIRTY_ROOT_CAP {
            std::fs::write(
                fixture.root.join(format!("overflow/file-{index:05}.txt")),
                "file",
            )
            .unwrap();
        }
        wait_until("an overflow withdraws early reads", BUDGET, || {
            if host.get(&get("first")).is_err() && host.find(&find()).is_err() {
                Observed::Met(())
            } else {
                Observed::pending("early authority still stands")
            }
        })
        .unwrap();
        probe.release();
    });
    ready(&host);
    host.get(&get("first")).unwrap();
}

/// Contract item 18: an established early hold survives healthy promotion.
#[test]
fn established_holds_survive_promotion() {
    let fixture = Fixture::new("early-promotion");
    let construction = Probe::new([LoadingBoundary::StepComplete(Step::Structure)]);
    let reads = Probe::new([LoadingBoundary::QueryEstablished]);
    let host = fixture.host(Arc::new(SplitProbe {
        construction: construction.clone(),
        reads: reads.clone(),
    }));
    let early = std::thread::scope(|scope| {
        let _release_construction = Release(&construction);
        let _release_reads = Release(&reads);
        let _demand = host.demand(&name()).unwrap();
        construction.wait(LoadingBoundary::StepComplete(Step::Structure));
        let answer = spawn_get(scope, &host, get("first"));
        reads.wait(LoadingBoundary::QueryEstablished);
        construction.release();
        ready(&host);
        reads.release();
        answer.recv_timeout(BUDGET.work()).unwrap().unwrap()
    });
    assert!(warming(&early.answer.reading.trust));
    assert_eq!(
        json!(&early.answer.report),
        relations_loading(json!(host.get(&get("first")).unwrap().answer.report))
    );
}

/// Contract item 18: a contradiction known at exposure refuses an early answer,
/// a source-dependent refusal included: an ambiguity the rows derived, and a
/// bound read under the declaration the withdrawn build pinned.
#[test]
fn a_known_contradiction_fails_the_final_check_for_success_and_data_derived_refusals() {
    for case in ["success", "ambiguous", "unreadable bound"] {
        let fixture = Fixture::new("early-final-check");
        if case == "ambiguous" {
            std::fs::create_dir(fixture.root.join("one")).unwrap();
            std::fs::create_dir(fixture.root.join("two")).unwrap();
            std::fs::rename(
                fixture.root.join("first.md"),
                fixture.root.join("one/first.md"),
            )
            .unwrap();
            std::fs::write(fixture.root.join("two/first.md"), "Other first.\n").unwrap();
        }
        let construction = Probe::new([LoadingBoundary::StepComplete(Step::Structure)]);
        let reads = Probe::new([LoadingBoundary::QueryBuilt]);
        let host = fixture.host(Arc::new(SplitProbe {
            construction: construction.clone(),
            reads: reads.clone(),
        }));
        std::thread::scope(|scope| {
            let _release_construction = Release(&construction);
            let _release_reads = Release(&reads);
            let _demand = host.demand(&name()).unwrap();
            construction.wait(LoadingBoundary::StepComplete(Step::Structure));
            let (sent, result) = mpsc::sync_channel(1);
            let host_ref = &host;
            scope.spawn(move || {
                let error = if case == "unreadable bound" {
                    host_ref.find(&ranked("not-a-number")).map(|_| ())
                } else {
                    host_ref.get(&get("first")).map(|_| ())
                };
                let _ = sent.send(error);
            });
            reads.wait(LoadingBoundary::QueryBuilt);
            std::fs::rename(&fixture.root, fixture.scratch.join("moved-root")).unwrap();
            assert!(
                host.find(&find()).is_err(),
                "the synchronous root proof records the contradiction"
            );
            reads.release();
            let error = result.recv_timeout(BUDGET.work()).unwrap().unwrap_err();
            assert_still_indexing(&error);
            construction.release();
        });
    }
}

/// Contract item 18: an established early Get finds its root gone only at
/// final exposure, where no other request or build step checked it. Moving an
/// unwatched ancestor leaves the covered directory and its files untouched.
fn an_established_get_discovers_root_loss_only_at_final_exposure() {
    let mut fixture = Fixture::new("early-final-root-check");
    let ancestor = fixture.scratch.join("ancestor");
    std::fs::create_dir(&ancestor).unwrap();
    let registered = ancestor.join("vault");
    std::fs::rename(&fixture.root, &registered).unwrap();
    fixture.root = registered;
    let construction = Probe::new([LoadingBoundary::StepComplete(Step::Structure)]);
    let reads = Probe::new([LoadingBoundary::QueryBuilt]);
    let host = fixture.host(Arc::new(SplitProbe {
        construction: construction.clone(),
        reads: reads.clone(),
    }));
    std::thread::scope(|scope| {
        let _release_construction = Release(&construction);
        let _release_reads = Release(&reads);
        let _demand = host.demand(&name()).unwrap();
        construction.wait(LoadingBoundary::StepComplete(Step::Structure));
        let result = spawn_get(scope, &host, get("first"));
        reads.wait(LoadingBoundary::QueryBuilt);
        std::fs::rename(&ancestor, fixture.scratch.join("moved-ancestor")).unwrap();
        reads.release();
        assert_still_indexing(&result.recv_timeout(BUDGET.work()).unwrap().unwrap_err());
        construction.release();
    });
}

/// Contract item 19: a build whose registered root is lost after its watcher
/// authority was captured begins no construction, so a first read waiting on
/// the provisional attach is refused at once, never left to expire.
#[test]
fn a_root_lost_before_the_build_begins_refuses_its_waiter() {
    an_established_get_discovers_root_loss_only_at_final_exposure();
    let fixture = Fixture::new("early-declined-binding");
    let registered = fixture.scratch.join("registered");
    std::os::unix::fs::symlink(&fixture.root, &registered).unwrap();
    let probe = Probe::new([
        LoadingBoundary::AuthorityCaptured,
        LoadingBoundary::CanonicalPage,
    ]);
    norn_fs::watch::settle_prior_changes(fixture.scratch.root(), BUDGET.work()).unwrap();
    let host = Host::new(
        RegistryRead::from_entries([Registration::new(
            name(),
            VaultRoot::new(&registered).unwrap(),
        )]),
        fixture.ops(probe.clone()),
        LifecyclePolicy {
            idle_after: Duration::from_secs(7200),
            worker_slots: 1,
            watch_poll_interval: Duration::from_millis(25),
            // The Get starts the attach and spans authority capture, queuing,
            // the first page and the refusal on losing the registered root.
            read_settle_bound: BUDGET.dominating(4).work(),
            background_threads: norn_host::BACKGROUND_THREADS,
            background_turn_budget: norn_host::BACKGROUND_TURN_BUDGET,
        },
    )
    .unwrap();
    std::thread::scope(|scope| {
        let _release = Release(&probe);
        let result = spawn_get(scope, &host, get("first"));
        probe.wait(LoadingBoundary::AuthorityCaptured);
        waits(&host, 1);
        // Coverage keeps its physical root; only the registered spelling is lost.
        std::fs::remove_file(&registered).unwrap();
        probe.release();
        probe.wait(LoadingBoundary::CanonicalPage);
        let error = result.recv_timeout(BUDGET.work()).unwrap().unwrap_err();
        assert_eq!(error.code(), &ReasonCode::HostEntryNotReady);
        assert_eq!(host.read_evidence().settle_expiries, 0);
        probe.release();
    });
}

/// Holds every early read at its establishment while armed, counting them,
/// so reads can be made to occupy the reader budget.
#[derive(Default)]
struct Readers {
    state: Mutex<(bool, usize)>,
    moved: Condvar,
}
impl Readers {
    fn arm(&self) {
        *self.state.lock().unwrap() = (true, 0);
    }
    fn release(&self) {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).0 = false;
        self.moved.notify_all();
    }
    /// Wait until `count` reads are held, doing `meanwhile` before each look.
    fn wait(&self, count: usize, mut meanwhile: impl FnMut()) {
        wait_until("early reads established", BUDGET, || {
            meanwhile();
            let now = self.state.lock().unwrap().1;
            if now >= count {
                Observed::Met(())
            } else {
                Observed::pending(format!("{now} < {count}"))
            }
        })
        .unwrap();
    }
    fn established(&self) {
        let mut state = self.state.lock().unwrap();
        if !state.0 {
            return;
        }
        state.1 += 1;
        self.moved.notify_all();
        let (_released, timeout) = self
            .moved
            .wait_timeout_while(state, Duration::from_secs(60), |state| state.0)
            .unwrap();
        assert!(!timeout.timed_out(), "the read barrier was never released");
    }
}
struct ReleaseReaders<'a>(&'a Readers);
impl Drop for ReleaseReaders<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}
struct CapacityProbe {
    construction: Arc<Probe>,
    readers: Arc<Readers>,
}
impl LoadingProbe for CapacityProbe {
    fn authority(&self, authority: &norn_fs::watch::BuildAuthority) {
        self.construction.authority(authority);
    }
    fn at(&self, boundary: LoadingBoundary) {
        match boundary {
            LoadingBoundary::QueryEstablished => self.readers.established(),
            LoadingBoundary::QueryBuilt => {}
            _ => self.construction.at(boundary),
        }
    }
}

/// Contract item 17: an early read waiting for reader capacity keeps its one
/// deadline, refusing as capacity unavailable when it runs out; after Ready it
/// is served canonically; and a withdrawal wakes it to refuse at once, before
/// the reads holding the capacity give it back.
#[test]
fn early_capacity_waits_keep_the_deadline_and_reselect_after_promotion_or_withdrawal() {
    for transition in ["deadline", "promotion", "withdrawal"] {
        let fixture = Fixture::new("early-capacity");
        let construction = Probe::new([LoadingBoundary::StepComplete(Step::Structure)]);
        let readers = Arc::new(Readers::default());
        let mut policy = ProductionPolicy::new(2, 2).unwrap();
        policy.read_budget = norn_store::ReadBudgetPolicy::new(2, Duration::ZERO).unwrap();
        // The promoted read spans queuing for capacity, Ready, both held
        // answers and its own answer.
        // A withdrawal's bound outlasts the work budget the waiting read is
        // given to answer, so only the withdrawal can refuse it in time.
        let bound = match transition {
            "deadline" => Duration::from_millis(500),
            "promotion" => BUDGET.dominating(5).work(),
            _ => Duration::from_secs(60),
        };
        let host = fixture.host_over(
            ProductionEntryOps::new(fixture.dirs.clone(), policy).with_loading_probe(Arc::new(
                CapacityProbe {
                    construction: construction.clone(),
                    readers: readers.clone(),
                },
            )),
            bound,
        );
        std::thread::scope(|scope| {
            let _release_construction = Release(&construction);
            let _release_reads = ReleaseReaders(&readers);
            let _demand = host.demand(&name()).unwrap();
            construction.wait(LoadingBoundary::StepComplete(Step::Structure));
            // The deadline arm's bound is short, so a stalled machine can run it
            // out before a read has begun to acquire its connection. Such a read
            // says nothing about waiting for capacity, and is asked again.
            let lapsed = |answer: &GetAnswer| {
                transition == "deadline"
                    && answer
                        .as_ref()
                        .is_err_and(|refused| refused.code() == &ReasonCode::HostReaderUnavailable)
            };
            let asked = Instant::now();
            let initial = loop {
                let answer = get_while_held(scope, &host, get("first"));
                if !lapsed(&answer) || asked.elapsed() >= BUDGET.work() {
                    break answer.unwrap();
                }
            };
            readers.arm();
            let mut held = [(); 2].map(|()| spawn_get(scope, &host, get("first")));
            readers.wait(2, || {
                if transition == "deadline" {
                    for read in &mut held {
                        if let Ok(answer) = read.try_recv() {
                            assert!(lapsed(&answer), "{answer:?}");
                            *read = spawn_get(scope, &host, get("first"));
                        }
                    }
                }
            });
            let [held_one, held_two] = held;
            assert_eq!(host.read_budget_census().live_connections, 2);
            let waits_before = host.read_budget_census().waits;
            let mut waiting = spawn_get(scope, &host, get("first"));
            let mut ended = None;
            wait_until("a third early read waits for capacity", BUDGET, || {
                if transition == "deadline" && ended.is_none() {
                    ended = waiting.try_recv().ok();
                }
                let census = host.read_budget_census();
                if let Some(answer) = &ended {
                    assert!(lapsed(answer), "{answer:?}");
                    if census.waits == waits_before {
                        ended = None;
                        waiting = spawn_get(scope, &host, get("first"));
                    }
                }
                // The deadline arm's read may already have expired. Its ended
                // wait stays counted, and shows that it queued.
                let expired = transition == "deadline" && census.waits > waits_before;
                if census.waiting_reads == 1 || expired {
                    Observed::Met(())
                } else {
                    Observed::pending("the third read has not queued")
                }
            })
            .unwrap();
            match transition {
                "deadline" => {
                    let answer =
                        ended.unwrap_or_else(|| waiting.recv_timeout(BUDGET.work()).unwrap());
                    assert_eq!(
                        answer.unwrap_err().code(),
                        &ReasonCode::HostReaderUnavailable
                    );
                    assert_eq!(host.read_budget_census().live_connections, 2);
                    readers.release();
                    held_one.recv_timeout(BUDGET.work()).unwrap().unwrap();
                    held_two.recv_timeout(BUDGET.work()).unwrap().unwrap();
                    construction.release();
                    ready(&host);
                }
                "promotion" => {
                    construction.release();
                    ready(&host);
                    assert_eq!(host.read_budget_census().live_connections, 2);
                    readers.release();
                    held_one.recv_timeout(BUDGET.work()).unwrap().unwrap();
                    held_two.recv_timeout(BUDGET.work()).unwrap().unwrap();
                    let promoted = waiting.recv_timeout(BUDGET.work()).unwrap().unwrap();
                    assert_eq!(promoted.answer.reading.trust, TrustState::Ready);
                    assert_eq!(promoted.answer.reading.epoch, initial.answer.reading.epoch);
                    assert_eq!(
                        json!(&initial.answer.report),
                        relations_loading(json!(&promoted.answer.report))
                    );
                }
                "withdrawal" => {
                    std::fs::rename(&fixture.root, fixture.scratch.join("moved-root")).unwrap();
                    assert!(host.find(&find()).is_err());
                    assert_eq!(
                        waiting
                            .recv_timeout(BUDGET.work())
                            .unwrap()
                            .unwrap_err()
                            .code(),
                        &ReasonCode::HostEntryNotReady,
                        "a withdrawal wakes a capacity wait before held reads release"
                    );
                    readers.release();
                    assert!(held_one.recv_timeout(BUDGET.work()).unwrap().is_err());
                    assert!(held_two.recv_timeout(BUDGET.work()).unwrap().is_err());
                    construction.release();
                }
                _ => unreachable!(),
            }
            assert!(host.read_budget_census().peak_connections <= 2);
            assert_eq!(
                host.read_evidence().gate_retakes_within_establishing_holds,
                0
            );
        });
    }
}

/// Contract item 20: damage only an early read meets closes the build's
/// capabilities at once, and the attach that installs that store publishes the
/// damage in place of `Ready` and rebuilds it through the claim path.
#[test]
fn early_damage_takes_the_rebuild_path() {
    an_early_environmental_failure_is_not_damage();
    let fixture = Fixture::new("early-damage");
    // The closing transaction has run: the build writes and reads no more of
    // the store, so the damage below is met by the early read alone.
    let probe = Probe::new([LoadingBoundary::Published(Step::FullTextComplete)]);
    let ops = fixture.ops(probe.clone());
    let account = ops.account();
    let host = fixture.host_over(ops, norn_host::READ_SETTLE_BOUND);
    std::thread::scope(|_| {
        let _release = Release(&probe);
        let _demand = host.demand(&name()).unwrap();
        probe.wait(LoadingBoundary::Published(Step::FullTextComplete));
        damage_every_table(&fixture.store_path());
        let refused = host.find(&ranked("2")).unwrap_err();
        assert_eq!(
            refused.code(),
            &ReasonCode::HostEntryNotReady,
            "{refused:?}"
        );
        let began = Instant::now();
        assert!(host.find(&ranked("2")).is_err());
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "the build's reads are closed"
        );
        probe.release();
    });
    // The first `Ready` is the rebuild's: the attach published none over the
    // store the read found damaged.
    ready(&host);
    assert_eq!(account.read().from_zero_builds, 2);
    host.get(&get("first")).unwrap();
    assert_eq!(
        host.find(&ranked("2"))
            .unwrap()
            .answer
            .report
            .page
            .rows
            .len(),
        1
    );
}

/// Contract item 8, the rebuild leg: a damage-triggered rebuild of a served
/// vault publishes warming once its construction begins and admits reads as a
/// first build does, so a Get issued mid-content is pulled ahead and answers
/// before the content step ends, and the rebuilt store equals one built from
/// scratch.
#[test]
fn a_rebuild_under_a_damage_verdict_serves_early_reads_once_its_construction_begins() {
    let fixture = Fixture::new("early-rebuild-leg");
    let probe = Probe::new([]);
    let ops = fixture.ops(probe.clone());
    let account = ops.account();
    // The Get spans queuing, the rebuild's drain and its answer.
    let host = fixture.host_over(ops, BUDGET.dominating(3).work());
    let _demand = host.demand(&name()).unwrap();
    ready(&host);
    {
        let mut state = probe.state.lock().unwrap();
        state.seen.clear();
        state.next = [
            LoadingBoundary::StepComplete(Step::Names),
            LoadingBoundary::CanonicalPage,
            LoadingBoundary::RequestsDrained,
        ]
        .into_iter()
        .collect();
    }
    damage_every_table(&fixture.store_path());
    let early = std::thread::scope(|scope| {
        let _release = Release(&probe);
        wait_until(
            "a read meets the damage and the rebuild begins",
            BUDGET,
            || {
                let _ = host.count(&CountParams::new(address()));
                if probe.state.lock().unwrap().current.is_some() {
                    Observed::Met(())
                } else {
                    Observed::pending("no rebuild yet")
                }
            },
        )
        .unwrap();
        probe.wait(LoadingBoundary::StepComplete(Step::Names));
        assert!(
            warming(&host.state(&name()).unwrap()),
            "the rebuild publishes warming once its construction begins"
        );
        probe.release();
        // The first content chunk is written; `first.md` is still a name.
        probe.wait(LoadingBoundary::CanonicalPage);
        let settled = host.read_evidence().settle_waits;
        let answer = spawn_get(scope, &host, get("first"));
        waits(&host, settled + 1);
        probe.release();
        probe.wait(LoadingBoundary::RequestsDrained);
        let early = answer.recv_timeout(BUDGET.work()).unwrap().unwrap();
        assert!(
            !probe
                .seen()
                .contains(&LoadingBoundary::Published(Step::Content)),
            "answered after the content step"
        );
        assert!(probe.seen().contains(&LoadingBoundary::TargetReady));
        probe.release();
        early
    });
    ready(&host);
    assert!(warming(&early.answer.reading.trust));
    let ready_get = host.get(&get("first")).unwrap();
    assert_eq!(
        json!(&early.answer.report),
        relations_loading(json!(&ready_get.answer.report))
    );
    assert_eq!(account.read().from_zero_builds, 2);
    drop(host);
    project(&fixture.store_path(), &fixture.root).assert_equivalent(
        &from_scratch(&fixture, "reference"),
        "a rebuild that served early reads derives the same store",
    );
}

/// Contract item 20: an early read's environmental failure is not damage.
fn an_early_environmental_failure_is_not_damage() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new("early-environmental");
    let probe = Probe::new([LoadingBoundary::StepComplete(Step::Content)]);
    let ops = fixture.ops(probe.clone());
    let account = ops.account();
    let host = fixture.host_over(ops, norn_host::READ_SETTLE_BOUND);
    std::thread::scope(|_| {
        let _release = Release(&probe);
        let _demand = host.demand(&name()).unwrap();
        probe.wait(LoadingBoundary::StepComplete(Step::Content));
        let store = fixture.store_path();
        let mode = std::fs::metadata(&store).unwrap().permissions().mode();
        std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o000)).unwrap();
        let refused = host.find(&ranked("2"));
        std::fs::set_permissions(&store, std::fs::Permissions::from_mode(mode)).unwrap();
        let refused = refused.unwrap_err();
        assert_eq!(
            refused.code(),
            &ReasonCode::HostReaderUnavailable,
            "{refused:?}"
        );
        // The capability stands.
        assert_answered(host.find(&ranked("2")), &probe);
        probe.release();
    });
    ready(&host);
    assert_eq!(account.read().from_zero_builds, 1);
}

/// Contract items 20 and 26: a recovery whose from-zero build an early read
/// found damaged publishes that damage in place of what it would otherwise
/// publish, and hands on to the rebuild it owes before any other work runs
/// over the damaged store.
#[test]
fn an_empty_store_recovery_over_damage_an_early_read_met_rebuilds() {
    let fixture = Fixture::with_schema("early-damaged-recovery", "version: 1\nfields: [oops\n");
    // The recovery's closing transaction has run, so the damage below is met
    // by the early read alone; the next build to capture authority is the
    // rebuild's, held there so what ran before it can be read.
    let probe = Probe::new([
        LoadingBoundary::Published(Step::FullTextComplete),
        LoadingBoundary::AuthorityCaptured,
    ]);
    let ops = fixture.ops(probe.clone());
    let account = ops.account();
    let host = fixture.host_over(ops, norn_host::READ_SETTLE_BOUND);
    std::thread::scope(|_| {
        let _release = Release(&probe);
        let _demand = host.demand(&name()).unwrap();
        wait_until(
            "the undeclarable attach withholds trust",
            BUDGET,
            || match host.state(&name()) {
                Err(error) if error.code() == &ReasonCode::HostEntryUntrusted => Observed::Met(()),
                other => Observed::pending(format!("{other:?}")),
            },
        )
        .unwrap();
        std::fs::write(
            fixture.root.join(".norn/schema.yaml"),
            "version: 1\nfields:\n  rank: { type: number }\n",
        )
        .unwrap();
        // The recovery watches anew, and FSEvents can deliver this write
        // after it attaches: an accepted fact that withdraws its build's
        // authority before the damage is met.
        norn_fs::watch::settle_prior_changes(fixture.scratch.root(), BUDGET.work()).unwrap();
        wait_until("the recovery's build closes", BUDGET, || {
            let _ = host.demand(&name());
            if probe
                .seen()
                .contains(&LoadingBoundary::Published(Step::FullTextComplete))
            {
                Observed::Met(())
            } else {
                Observed::pending("no recovery build yet")
            }
        })
        .unwrap();
        probe.wait(LoadingBoundary::Published(Step::FullTextComplete));
        damage_every_table(&fixture.store_path());
        let refused = host.find(&ranked("2")).unwrap_err();
        assert_eq!(
            refused.code(),
            &ReasonCode::HostEntryNotReady,
            "{refused:?}"
        );
        probe.release();
        probe.wait(LoadingBoundary::AuthorityCaptured);
        // The rebuild has captured its authority and built nothing yet, and
        // the entry already answers with the damage the early read met.
        let damaged = host.state(&name()).unwrap_err();
        assert_eq!(
            damaged.code(),
            &ReasonCode::HostEntryUntrusted,
            "{damaged:?}"
        );
        assert_eq!(account.read().rebuilds_run, 1);
        probe.release();
    });
    // The first `Ready` is the rebuild's: the recovery published none over
    // the store the read found damaged.
    ready(&host);
    assert_eq!(account.read().rebuilds_run, 1);
    host.get(&get("first")).unwrap();
    assert_eq!(
        host.find(&ranked("2"))
            .unwrap()
            .answer
            .report
            .page
            .rows
            .len(),
        1
    );
}

// ---------------------------------------------------------------------------
// Get pull-ahead and commit-on-pending.
// ---------------------------------------------------------------------------

/// Whether `early` is `ready` with relation parts read as loading: a link's
/// targets null beside `health: loading`, and a findings column or page
/// `unknown(loading)`. A page cursor names its snapshot, so either both pages
/// continue or neither does. A finding's generation names the write that filed
/// it. Only a later filing can have a different row ID. Every other part is
/// equal.
fn modulo_loading(early: &serde_json::Value, ready: &serde_json::Value) -> bool {
    use serde_json::Value;
    let loading = serde_json::json!({"state": "unknown", "reason": "loading"});
    match (early, ready) {
        (Value::Object(early_object), Value::Object(ready_object)) => {
            let link = early_object.get("health") == Some(&Value::from("loading"))
                && early_object.get("targets") == Some(&Value::Null)
                && ready_object.contains_key("targets");
            // Check both row shapes, including the unsigned IDs, before
            // allowing a refile. Other objects can carry IDs too.
            let finding =
                |row: &Value| serde_json::from_value::<norn_wire::FindingRow>(row.clone());
            let refiled = early_object.contains_key("generation")
                && matches!(
                    (finding(early), finding(ready)),
                    (Ok(before), Ok(after)) if before.generation < after.generation
                );
            early_object.len() == ready_object.len()
                && early_object.iter().all(|(key, value)| {
                    let Some(standing) = ready_object.get(key) else {
                        return false;
                    };
                    if matches!(key.as_str(), "id" | "generation") {
                        return value == standing || refiled;
                    }
                    (link && (key == "health" || key == "targets"))
                        || (*value == loading && standing.get("state").is_some())
                        // A cursor names its snapshot's generation.
                        || (key == "next" && value.is_string() && standing.is_string())
                        || modulo_loading(value, standing)
                })
        }
        (Value::Array(early_items), Value::Array(ready_items)) => {
            early_items.len() == ready_items.len()
                && early_items
                    .iter()
                    .zip(ready_items)
                    .all(|(early, ready)| modulo_loading(early, ready))
        }
        _ => early == ready,
    }
}

#[test]
fn only_a_refiled_finding_can_change_its_row_id() {
    let early = serde_json::json!({
        "kind": "document/unreadable", "severity": "error", "path": "broken.md",
        "message": "unreadable", "head": {"candidates": [], "total": 0},
        "generation": 4, "id": 1
    });
    let mut ready = early.clone();
    ready["generation"] = json!(16);
    assert!(modulo_loading(&early, &ready));
    assert!(!modulo_loading(&ready, &early), "generation went backwards");

    ready["id"] = json!(5);
    assert!(modulo_loading(&early, &ready));
    for (key, value) in [
        ("generation", json!(4)),
        ("id", json!("5")),
        ("id", json!(-1)),
        ("message", json!("different detail")),
    ] {
        let mut changed = ready.clone();
        changed[key] = value;
        assert!(!modulo_loading(&early, &changed), "accepted {changed}");
    }

    // A diagnostic with the same labels but no finding row.
    let diagnostic = |id, generation| {
        serde_json::json!({
            "kind": "other", "severity": "error", "message": "unreadable",
            "id": id, "generation": generation
        })
    };
    assert!(!modulo_loading(&diagnostic(1, 4), &diagnostic(5, 16)));
}

/// A whole answer, or its refusal, for a failed comparison to print.
macro_rules! printed {
    ($answer:expr) => {
        match $answer {
            Ok(answered) => format!("{:#}", json!(&answered.answer)),
            Err(refusal) => format!("refusal {:#}", json!(refusal)),
        }
    };
}

/// An early answer, or its refusal, against the same request's Ready answer:
/// equal modulo loading parts, or the not-ready refusal. A failed comparison
/// prints both answers whole. An early not-ready refusal is not compared with
/// Ready, and its check prints only that refusal.
macro_rules! assert_exact {
    ($what:expr, $early:expr, $ready:expr $(,)?) => {{
        let (what, early, ready) = ($what, $early, $ready);
        let differs = |why: &str| -> ! {
            panic!(
                "{what}: {why}: early {} against ready {}",
                printed!(early),
                printed!(ready)
            )
        };
        match (early, ready) {
            (Ok(answered), Ok(settled)) => {
                if !warming(&answered.answer.reading.trust) {
                    differs("the early read was not answered early");
                }
                if !modulo_loading(
                    &json!(&answered.answer.report),
                    &json!(&settled.answer.report),
                ) {
                    differs("the reports differ");
                }
            }
            (Err(refusal), _) if refusal.code() == &ReasonCode::HostEntryNotReady => {
                assert_still_indexing(refusal)
            }
            (Err(refusal), Err(settled)) => {
                if json!(refusal) != json!(settled) {
                    differs("the refusals differ");
                }
            }
            _ => differs("one answered and the other refused"),
        }
    }};
}

/// The first page cursor an answer carries, for its continuation.
fn next_cursor(value: &serde_json::Value) -> Option<norn_wire::Cursor> {
    match value {
        serde_json::Value::Object(object) => object
            .get("next")
            .filter(|next| !next.is_null())
            .map(|next| serde_json::from_value(next.clone()).unwrap())
            .or_else(|| object.values().find_map(next_cursor)),
        serde_json::Value::Array(items) => items.iter().find_map(next_cursor),
        _ => None,
    }
}

/// Contract item 7: a Get issued mid-content is pulled ahead at the next chunk
/// boundary and answers before the content step ends, equal to the same Get
/// at Ready except its loading parts; its continuation reads the same.
#[test]
fn a_requested_document_answers_before_content_ends() {
    let fixture = Fixture::new("early-pull-ahead");
    let probe = Probe::new([
        LoadingBoundary::StepComplete(Step::Names),
        LoadingBoundary::CanonicalPage,
        LoadingBoundary::RequestsDrained,
    ]);
    let ops = fixture.ops(probe.clone());
    let account = ops.account();
    // The page spans queuing, the shared drain and both answers.
    let host = fixture.host_over(ops, BUDGET.dominating(4).work());
    let tags = get("first")
        .with_collection(norn_wire::CollectionSelector::Tags)
        .with_limit(1);
    let (early, page, continued) = std::thread::scope(|scope| {
        let _release = Release(&probe);
        let _demand = host.demand(&name()).unwrap();
        probe.wait(LoadingBoundary::StepComplete(Step::Names));
        probe.release();
        // The first content chunk is written; `first.md` is still a name.
        probe.wait(LoadingBoundary::CanonicalPage);
        let answer = spawn_get(scope, &host, get("first"));
        let page = spawn_get(scope, &host, tags.clone());
        waits(&host, 2);
        probe.release();
        probe.wait(LoadingBoundary::RequestsDrained);
        // Both shapes shared one slot and answer while the build is held.
        let early = answer.recv_timeout(BUDGET.work()).unwrap().unwrap();
        let page = page.recv_timeout(BUDGET.work()).unwrap().unwrap();
        assert!(
            !probe
                .seen()
                .contains(&LoadingBoundary::Published(Step::Content)),
            "answered after the content step"
        );
        assert!(probe.seen().contains(&LoadingBoundary::TargetReady));
        // Both were admitted under the names step, their target pulled ahead.
        assert_eq!(
            host.read_evidence().early_reads_served,
            norn_host::EarlyReadsServed {
                names: 2,
                ..Default::default()
            }
        );
        probe.release();
        // A ready target lives only while an interest holds it: the
        // continuation queues again and is answered at a later drain.
        let cursor = next_cursor(&json!(&page.answer.report));
        let continued = cursor.map(|cursor| {
            spawn_get(scope, &host, tags.clone().with_after(cursor))
                .recv_timeout(BUDGET.work())
                .expect("the tag page continuation to answer after the build resumes")
        });
        (early, page, continued)
    });
    ready(&host);
    assert!(warming(&early.answer.reading.trust));
    let ready_get = host.get(&get("first")).unwrap();
    assert_eq!(
        json!(&early.answer.report),
        relations_loading(json!(&ready_get.answer.report))
    );
    let ready_page = host.get(&tags).unwrap();
    assert_exact!(
        "a tags page",
        &Ok::<_, norn_wire::ErrorEnvelope>(page),
        &Ok::<_, norn_wire::ErrorEnvelope>(ready_page)
    );
    // The continuation reads the same rows, reporting at most that its
    // snapshot's generation moved since the early page.
    let continued = continued.expect("a tags page of one continues").unwrap();
    let continued = json!(&continued.answer.report);
    let cursor = next_cursor(&json!(&host.get(&tags).unwrap().answer.report)).unwrap();
    let ready_continued = json!(
        &host
            .get(&tags.clone().with_after(cursor))
            .unwrap()
            .answer
            .report
    );
    assert_eq!(
        continued["page"]["page"]["value"]["rows"],
        ready_continued["page"]["page"]["value"]["rows"]
    );
    assert!(
        continued["page"]["page"]["value"]["moved"]
            .as_array()
            .unwrap()
            .iter()
            .all(|moved| moved == "generation"),
        "{continued:#}"
    );
    // Its content and structure ran ahead once, each document read once.
    let evidence = account.read();
    assert_eq!(evidence.pull_ahead_documents, 2, "{evidence:?}");
    // Five steps, and at least the one target set published ready.
    assert!(evidence.construction_publications >= 6, "{evidence:?}");
    assert!(evidence.construction_commits_for_requests >= 1);
    assert_eq!(evidence.content_rows_written, DOCUMENTS);
    assert_eq!(evidence.documents_read_by_build, DOCUMENTS);
    // The continuation queues again unless Structure published first.
    assert!((1..=2).contains(&host.read_evidence().pull_ahead_requests));
}

/// **A get naming sections is admitted as an anchored get is**: its one
/// target is pulled ahead and answered before the content step ends, holding
/// what the Ready answer holds.
#[test]
fn a_get_of_named_sections_is_admitted_as_an_anchored_get_is() {
    let fixture = Fixture::new("early-named-sections");
    let probe = Probe::new([
        LoadingBoundary::StepComplete(Step::Names),
        LoadingBoundary::CanonicalPage,
        LoadingBoundary::RequestsDrained,
    ]);
    // The section Get spans queuing, the drain and its answer.
    let host = fixture.host_bound(probe.clone(), BUDGET.dominating(3).work());
    let sectioned = get("first").with_sections(["First", "Gone"]);
    let early = std::thread::scope(|scope| {
        let _release = Release(&probe);
        let _demand = host.demand(&name()).unwrap();
        probe.wait(LoadingBoundary::StepComplete(Step::Names));
        probe.release();
        probe.wait(LoadingBoundary::CanonicalPage);
        let answer = spawn_get(scope, &host, sectioned.clone());
        waits(&host, 1);
        probe.release();
        probe.wait(LoadingBoundary::RequestsDrained);
        let early = answer.recv_timeout(BUDGET.work()).unwrap().unwrap();
        assert!(
            !probe
                .seen()
                .contains(&LoadingBoundary::Published(Step::Content))
        );
        assert_eq!(
            host.read_evidence().early_reads_served,
            norn_host::EarlyReadsServed {
                names: 1,
                ..Default::default()
            }
        );
        probe.release();
        early
    });
    ready(&host);
    assert!(warming(&early.answer.reading.trust));
    let settled = host.get(&sectioned).unwrap();
    assert_eq!(early.answer.unsatisfied, settled.answer.unsatisfied);
    assert_eq!(json!(&early.answer.report), json!(&settled.answer.report));
}

/// Contract item 9: a by-name target ambiguous among provisional names answers
/// ambiguous only once every candidate passed step 2; a byte-quarantined
/// candidate leaves a unique answer; a class over one chunk, and a Get naming
/// an undeclared field, wait for vault-wide Structure.
///
/// The host's read bound equals the combined budgets of the seven waits
/// that the read can span. The assertions check publication order.
#[test]
fn a_provisional_ambiguity_waits_for_its_candidates() {
    let fixture = Fixture::new("early-provisional-ambiguity");
    fixture.add("b/dup.md", "# B\n");
    fixture.add("c/dup.md", "# C\n");
    fixture.add("c/solo.md", "# Solo\n");
    fixture.add("d/solo.md", b"\xff\xfe not a document");
    for folder in ["x", "y", "z"] {
        fixture.add(&format!("{folder}/many.md"), "# Many\n");
    }
    let probe = Probe::new([
        LoadingBoundary::StepComplete(Step::Names),
        LoadingBoundary::StepComplete(Step::Content),
        LoadingBoundary::StepComplete(Step::Structure),
    ]);
    let host = fixture.host_bound(probe.clone(), BUDGET.work() * 7);
    let undeclared = get("solo").with_columns([Column::path(), Column::field("color")]);
    let (dup, solo, many, colored) = std::thread::scope(|scope| {
        let _release = Release(&probe);
        let _demand = host.demand(&name()).unwrap();
        probe.wait(LoadingBoundary::StepComplete(Step::Names));
        let dup = spawn_get(scope, &host, get("dup"));
        let solo = spawn_get(scope, &host, get("solo"));
        let many = spawn_get(scope, &host, get("many"));
        let colored = spawn_get(scope, &host, undeclared.clone());
        waits(&host, 4);
        probe.release();
        // Held before Structure publishes: only pulled-ahead targets answer.
        probe.wait(LoadingBoundary::StepComplete(Step::Content));
        let dup = dup.recv_timeout(BUDGET.work()).unwrap();
        let solo = solo.recv_timeout(BUDGET.work()).unwrap();
        assert!(
            many.try_recv().is_err(),
            "a class over one chunk was answered before vault-wide Structure"
        );
        assert!(
            colored.try_recv().is_err(),
            "an undeclared field was answered before vault-wide Structure"
        );
        probe.release();
        // Held at the step that admits them, so neither read can wake to an
        // entry that is already Ready and answer from it instead.
        probe.wait(LoadingBoundary::StepComplete(Step::Structure));
        let many = many.recv_timeout(BUDGET.work()).unwrap();
        let colored = colored.recv_timeout(BUDGET.work()).unwrap();
        assert_answered(colored.as_ref().map(|_| ()).map_err(Clone::clone), &probe);
        probe.release();
        (dup, solo, many, colored)
    });
    ready(&host);
    let ambiguous = dup.as_ref().unwrap_err();
    assert_eq!(
        ambiguous.code(),
        &ReasonCode::VaultAmbiguousTarget,
        "{ambiguous:?}"
    );
    assert_eq!(json!(ambiguous), json!(host.get(&get("dup")).unwrap_err()));
    assert_exact!("a unique answer", &solo, &host.get(&get("solo")));
    match &solo.as_ref().unwrap().answer.report {
        norn_wire::GetReport::Record { document, .. } => {
            assert_eq!(document.path.as_str(), "c/solo.md")
        }
        other => panic!("{other:?}"),
    }
    assert_exact!("a class over one chunk", &many, &host.get(&get("many")));
    assert_exact!("an undeclared field", &colored, &host.get(&undeclared));
    assert_eq!(
        many.unwrap_err().code(),
        &ReasonCode::VaultAmbiguousTarget,
        "three candidates"
    );
}

/// Contract item 21, for a document whose bytes cannot be read: its record,
/// pulled ahead during content, equals its Ready answer, though a report at it
/// makes the build file its finding again in between.
///
/// By the end of Structure, another finding has been filed. Filing the
/// unreadable document again can change both its row ID and generation.
///
/// The host's read bound equals the combined budgets of the three waits
/// that the read can span. The assertions check publication order.
#[test]
fn an_unreadable_documents_early_answer_equals_ready() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new("early-unreadable-document");
    fixture.add("broken.md", "# Broken\n");
    let withhold = |mode| {
        let permissions = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(fixture.root.join("broken.md"), permissions).unwrap();
    };
    withhold(0o000);
    let probe = Probe::new([
        LoadingBoundary::StepComplete(Step::Names),
        LoadingBoundary::RequestsDrained,
        LoadingBoundary::StepComplete(Step::Structure),
    ]);
    let host = fixture.host_bound(probe.clone(), BUDGET.work() * 3);
    let early = std::thread::scope(|scope| {
        let _release = Release(&probe);
        let _demand = host.demand(&name()).unwrap();
        probe.wait(LoadingBoundary::StepComplete(Step::Names));
        let early = spawn_get(scope, &host, get("broken"));
        waits(&host, 1);
        probe.release();
        probe.wait(LoadingBoundary::RequestsDrained);
        let early = early.recv_timeout(BUDGET.work()).unwrap();
        probe.release();
        probe.wait(LoadingBoundary::StepComplete(Step::Structure));
        // Still unreadable: the report changes nothing an answer says of it.
        probe.change(&["broken.md"], || withhold(0o200));
        probe.release();
        early
    });
    ready(&host);
    let settled = host.get(&get("broken"));
    assert_exact!("an unreadable document", &early, &settled);
    let filing = |answer: &GetAnswer| {
        let report = json!(&answer.as_ref().unwrap().answer.report);
        let finding = &report["document"]["findings"]["value"]["items"][0];
        assert_eq!(finding["kind"], "document/unreadable", "{report:#}");
        (
            finding["generation"].as_u64().unwrap(),
            finding["id"].as_u64().unwrap(),
        )
    };
    let (early_generation, early_id) = filing(&early);
    let (ready_generation, ready_id) = filing(&settled);
    assert!(
        early_generation < ready_generation,
        "the report never made the build file the finding again"
    );
    assert_ne!(early_id, ready_id, "the case did not exercise a new row ID");
}

/// One Get of each of `count` distinct targets named under `prefix`.
fn spawn_gets<'scope>(
    scope: &'scope std::thread::Scope<'scope, '_>,
    host: &'scope Host<ProductionEntryOps>,
    prefix: &str,
    count: usize,
) -> Vec<mpsc::Receiver<GetAnswer>> {
    (0..count)
        .map(|n| spawn_get(scope, host, get(&format!("{prefix}-{n:03}"))))
        .collect()
}

/// Contract item 10: at most 256 distinct live targets are queued; duplicates
/// share a slot; an expired interest frees its slot; the 257th distinct
/// target gets no pull-ahead and still answers after vault-wide Structure.
///
/// Expiry and the queue's bound each have their own host: the first needs a
/// read bound short enough to run out, and the second one that a slow test
/// cannot reach.
#[test]
fn pending_requests_are_bounded_and_duplicates_share_a_slot() {
    const BOUND: usize = 256;
    // Interests that expire release their slots, ready or not.
    {
        let fixture = Fixture::new("early-expired-interests");
        let probe = Probe::new([LoadingBoundary::StepComplete(Step::Names)]);
        let host = fixture.host_bound(probe.clone(), Duration::from_secs(6));
        std::thread::scope(|scope| {
            let _release = Release(&probe);
            let _demand = host.demand(&name()).unwrap();
            probe.wait(LoadingBoundary::StepComplete(Step::Names));
            let gone = spawn_gets(scope, &host, "gone", BOUND);
            joined(&host, BOUND as u64);
            for answer in gone {
                assert_still_indexing(&answer.recv_timeout(BUDGET.work()).unwrap().unwrap_err());
            }
            // The count is cumulative, so it holds even if these expire too.
            let _next = spawn_gets(scope, &host, "next", BOUND);
            joined(&host, 2 * BOUND as u64);
        });
    }
    let fixture = Fixture::new("early-bounded-queue");
    let probe = Probe::new([
        LoadingBoundary::StepComplete(Step::Names),
        LoadingBoundary::RequestsDrained,
    ]);
    // A kept read spans the joins, the settle waits, the request past the
    // bound, the first drain and its own answer.
    let host = fixture.host_bound(probe.clone(), BUDGET.dominating(5).work());
    std::thread::scope(|scope| {
        let _release = Release(&probe);
        let _demand = host.demand(&name()).unwrap();
        probe.wait(LoadingBoundary::StepComplete(Step::Names));
        let mut kept = spawn_gets(scope, &host, "kept", BOUND);
        // Duplicates share their target's slot.
        kept.extend((0..2).map(|_| spawn_get(scope, &host, get("kept-000"))));
        joined(&host, BOUND as u64);
        waits(&host, BOUND as u64 + 2);
        let reads = host.read_evidence();
        assert_eq!(
            (reads.pull_ahead_requests, reads.requests_past_bound),
            (BOUND as u64, 0),
            "a duplicate took a slot of its own"
        );
        let extra = spawn_get(scope, &host, get("extra"));
        wait_until("a request past the bound", BUDGET, || {
            match host.read_evidence().requests_past_bound {
                1 => Observed::Met(()),
                seen => Observed::pending(format!("{seen}")),
            }
        })
        .unwrap();
        probe.release();
        // The first drain readies every queued target; none needs a document.
        probe.wait(LoadingBoundary::RequestsDrained);
        for answer in kept {
            let refused = answer.recv_timeout(BUDGET.work()).unwrap().unwrap_err();
            assert_eq!(
                refused.code(),
                &ReasonCode::VaultUnknownTarget,
                "{refused:?}"
            );
        }
        assert!(
            extra.try_recv().is_err(),
            "the 257th target was pulled ahead"
        );
        probe.release();
        let refused = extra.recv_timeout(BUDGET.work()).unwrap().unwrap_err();
        assert_eq!(
            refused.code(),
            &ReasonCode::VaultUnknownTarget,
            "{refused:?}"
        );
    });
    // Once the answered reads release their slots, the 257th may join.
    let reads = host.read_evidence();
    assert!(
        (BOUND as u64..=BOUND as u64 + 1).contains(&reads.pull_ahead_requests),
        "{reads:?}"
    );
    assert_eq!(reads.requests_past_bound, 1);
    ready(&host);
}

/// The store a host attaching `fixture`'s tree with no early reader derives.
fn reference_store(fixture: &Fixture, label: &str) -> PathBuf {
    let dirs = ConfigDirs::new(
        fixture.scratch.join(format!("{label}-config")),
        fixture.scratch.join(format!("{label}-data")),
    )
    .unwrap();
    let path = dirs.derived_dir(&name()).join("store.sqlite3");
    let reference = Host::new(
        RegistryRead::from_entries([Registration::new(
            name(),
            VaultRoot::new(&fixture.root).unwrap(),
        )]),
        ProductionEntryOps::new(dirs, ProductionPolicy::new(2, 2).unwrap()),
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
    let demand = reference.demand(&name()).unwrap();
    ready(&reference);
    drop(demand);
    drop(reference);
    path
}

/// Every document's path beside its row id: the identities step 1 assigned.
fn path_ids(path: &Path) -> Vec<(String, i64)> {
    let database = norn_db::open_read_only(path).adopted.unwrap();
    let mut statement = database
        .connection()
        .prepare("SELECT path, id FROM documents ORDER BY path")
        .unwrap();
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn semantic(path: &Path) -> serde_json::Value {
    norn_store::startup_audit::audit(path, |_, _, _| Ok(())).unwrap()["semantic_sha256"].clone()
}

/// Contract item 22: a build that pulled many requests ahead derives the
/// store an ordinary build derives — projection, semantic digest and the
/// path-to-id map — and still reads and writes each document once.
#[test]
fn a_pulled_ahead_build_equals_an_ordinary_build() {
    let fixture = Fixture::new("early-pulled-ahead-equals");
    fixture.add("b/dup.md", "# B dup\n[[doc02]]\n");
    fixture.add("c/dup.md", "# C dup\n");
    fixture.add("alpha.md", b"\xff\xfe not a document");
    fixture.add("folder/alpha.md", "# Alpha\n[[first]] #group1\n");
    let documents = DOCUMENTS + 3;
    let probe = Probe::new([LoadingBoundary::StepComplete(Step::Names)]);
    let ops = fixture.ops(probe.clone());
    let account = ops.account();
    let targets: Vec<String> = (0..12)
        .rev()
        .map(|n| format!("doc{n:02}"))
        .chain(["first", "dup", "alpha", "folder/alpha"].map(String::from))
        .collect();
    // All targets queue together, then each answer has its own wait.
    let answer_waits = u32::try_from(targets.len()).unwrap();
    let host = fixture.host_over(ops, BUDGET.dominating(1 + answer_waits).work());
    std::thread::scope(|scope| {
        let _release = Release(&probe);
        let _demand = host.demand(&name()).unwrap();
        probe.wait(LoadingBoundary::StepComplete(Step::Names));
        let answers: Vec<_> = targets
            .iter()
            .map(|target| spawn_get(scope, &host, get(target)))
            .collect();
        waits(&host, targets.len() as u64);
        probe.release();
        for answer in answers {
            let _ = answer.recv_timeout(BUDGET.work()).unwrap();
        }
    });
    ready(&host);
    let evidence = account.read();
    assert!(evidence.pull_ahead_documents > 0, "{evidence:?}");
    assert_eq!(evidence.content_rows_written, documents, "{evidence:?}");
    assert_eq!(evidence.structure_rows_written, documents, "{evidence:?}");
    assert_eq!(
        evidence.documents_read_by_build,
        documents + 1,
        "{evidence:?}"
    );
    assert_eq!(evidence.document_opens, documents + 2, "{evidence:?}");
    drop(host);
    let reference = reference_store(&fixture, "reference");
    project(&fixture.store_path(), &fixture.root).assert_equivalent(
        &project(&reference, &fixture.root),
        "a pulled-ahead build derives the ordinary build's store",
    );
    assert_eq!(semantic(&fixture.store_path()), semantic(&reference));
    assert_eq!(path_ids(&fixture.store_path()), path_ids(&reference));
}

#[test]
fn untouched_gets_answer_through_the_pre_ready_reconcile() {
    let fixture = Fixture::new("reconcile-build-get");
    let probe = Probe::new([LoadingBoundary::FullTextBatch, LoadingBoundary::Reconciling]);
    // The Find spans queuing, the reconcile boundary, the untouched Get
    // and its own answer.
    let host = fixture.host_bound(probe.clone(), BUDGET.dominating(4).work());
    std::thread::scope(|scope| {
        let _release = Release(&probe);
        let _demand = host.demand(&name()).unwrap();
        probe.wait(LoadingBoundary::FullTextBatch);
        probe.change(&["late.md"], || {
            std::fs::write(fixture.root.join("late.md"), "# Late\n").unwrap();
        });
        let start = host.read_evidence().settle_waits;
        let waiting = spawn_find(scope, &host, find());
        waits(&host, start + 1);
        probe.release();
        probe.wait(LoadingBoundary::Reconciling);
        assert_answered(get_while_held(scope, &host, get("/first")), &probe);
        assert!(waiting.try_recv().is_err());
        probe.release();
        assert_answered(waiting.recv_timeout(BUDGET.work()).unwrap(), &probe);
    });
    ready(&host);
}

#[test]
fn a_schema_or_control_fact_withdraws_everything() {
    for path in [".norn/schema.yaml", norn_config::IN_VAULT_CONFIG_PATH] {
        let fixture = Fixture::new("control-build-withdrawal");
        let probe = Probe::new([LoadingBoundary::StepComplete(Step::Structure)]);
        let ops = fixture.ops(probe.clone());
        let account = ops.account();
        let host = fixture.host_over(ops, norn_host::READ_SETTLE_BOUND);
        {
            let _release = Release(&probe);
            let _demand = host.demand(&name()).unwrap();
            probe.wait(LoadingBoundary::StepComplete(Step::Structure));
            let bytes = if path.ends_with(".yaml") {
                "version: 1
fields:
  rank: { type: number }
"
            } else {
                ""
            };
            std::fs::write(fixture.root.join(path), bytes).unwrap();
            wait_until("control fact withdraws construction", BUDGET, || {
                if account.read().build_fact_withdrawals > 0 {
                    Observed::Met(())
                } else {
                    Observed::pending("control not accepted")
                }
            })
            .unwrap();
            assert_eq!(
                host.get(&get("/first")).unwrap_err().code(),
                &ReasonCode::HostEntryNotReady
            );
            probe.release();
            ready(&host);
        }
    }
}

#[test]
fn name_changes_land_before_ready_and_step_five_facts_wait_for_reconcile() {
    let fixture = Fixture::new("requeue-names");
    fixture.add("fallback/created.md", "# Fallback\n");
    let probe = Probe::new([
        LoadingBoundary::StepComplete(Step::Content),
        LoadingBoundary::StepComplete(Step::Structure),
        LoadingBoundary::Published(Step::Relations),
        LoadingBoundary::FullTextBatch,
    ]);
    let ops = fixture.ops(probe.clone());
    let account = ops.account();
    let host = fixture.host_over(ops, norn_host::READ_SETTLE_BOUND);
    let _release = Release(&probe);
    let _demand = host.demand(&name()).unwrap();
    probe.wait(LoadingBoundary::StepComplete(Step::Content));
    probe.change(
        &["created.md", "doc01.md", "doc02.md", "renamed.md"],
        || {
            fixture.add("created.md", "# Created\n");
            std::fs::remove_file(fixture.root.join("doc01.md")).unwrap();
            std::fs::rename(
                fixture.root.join("doc02.md"),
                fixture.root.join("renamed.md"),
            )
            .unwrap();
        },
    );
    probe.release();
    probe.wait(LoadingBoundary::StepComplete(Step::Structure));
    let created = host.get(&get("created")).unwrap();
    let norn_wire::GetReport::Record { document, .. } = created.answer.report else {
        panic!("a document Get returns a record");
    };
    assert_eq!(
        document.path.as_str(),
        "created.md",
        "the new exact candidate wins"
    );
    assert_answered(host.get(&get("renamed")), &probe);
    for target in ["doc01", "doc02"] {
        assert_eq!(
            host.get(&get(target)).unwrap_err().code(),
            &ReasonCode::VaultUnknownTarget
        );
    }
    probe.release();
    probe.wait(LoadingBoundary::Published(Step::Relations));
    let requeued = account.read().requeued_roots;
    probe.change(&["later.md"], || {
        fixture.add("later.md", "# Later\n");
    });
    probe.release();
    probe.wait(LoadingBoundary::FullTextBatch);
    assert_eq!(account.read().requeued_roots, requeued);
    probe.release();
    ready(&host);
    wait_until("untaken fact derived by reconcile", BUDGET, || {
        let spent = account.read();
        if spent.documents_derived > spent.documents_read_by_build {
            Observed::Met(())
        } else {
            Observed::pending("reconcile evidence not published")
        }
    })
    .unwrap();
    let spent = account.read();
    assert_eq!(spent.requeued_documents, 2);
    assert_eq!(spent.documents_derived, spent.documents_read_by_build + 1);
    drop(host);
    project(&fixture.store_path(), &fixture.root).assert_equivalent(
        &from_scratch(&fixture, "reference"),
        "taken and untaken facts",
    );
}

#[test]
fn link_advisories_requeued_during_step_four_equal_from_scratch() {
    let fixture = Fixture::new("relations-requeue-link-advisory");
    std::fs::create_dir_all(fixture.root.join("a")).unwrap();
    for path in std::iter::once("a-b.md".to_owned()).chain((0..16).map(|n| format!("a/x{n:02}.md")))
    {
        std::os::unix::fs::symlink(fixture.root.join("doc00.md"), fixture.root.join(&path))
            .unwrap();
    }
    let probe = Probe::new([
        LoadingBoundary::LinkHealthChunk,
        LoadingBoundary::Published(Step::Relations),
    ]);
    let ops = fixture.ops(probe.clone());
    let account = ops.account();
    let host = fixture.host_over(ops, norn_host::READ_SETTLE_BOUND);
    let _release = Release(&probe);
    let _demand = host.demand(&name()).unwrap();
    probe.wait(LoadingBoundary::LinkHealthChunk);
    probe.change(&["a-b.md", "a/x03.md", "a-c.md"], || {
        for path in ["a-b.md", "a/x03.md"] {
            std::fs::remove_file(fixture.root.join(path)).unwrap();
            std::os::unix::fs::symlink(fixture.root.join("doc00.md"), fixture.root.join(path))
                .unwrap();
        }
        std::os::unix::fs::symlink("doc00.md", fixture.root.join("a-c.md")).unwrap();
    });
    probe.release();
    probe.wait(LoadingBoundary::Published(Step::Relations));
    let n = account.read().requeued_roots;
    assert!(
        n >= 3,
        "Relations takes every link fact: requeued_roots = {n}"
    );
    probe.release();
    ready(&host);
    let advisories = host.inspect(&name()).unwrap().advisories;
    assert!(advises_link(&advisories, "a-c.md"), "{advisories:?}");
    drop(host);
    assert_eq!(advisories, reference_advisories(&fixture));
}

/// The advisories a second host's from-zero build over the fixture's tree, as
/// it now stands, reports at Ready.
fn reference_advisories(fixture: &Fixture) -> Vec<norn_host::AttachmentAdvisory> {
    let dirs = ConfigDirs::new(
        fixture.scratch.join("reference-config"),
        fixture.scratch.join("reference-data"),
    )
    .unwrap();
    let reference = fixture.host_over(
        ProductionEntryOps::new(dirs, ProductionPolicy::new(2, 2).unwrap()),
        norn_host::READ_SETTLE_BOUND,
    );
    let _demand = reference.demand(&name()).unwrap();
    ready(&reference);
    reference.inspect(&name()).unwrap().advisories
}

fn advises_link(advisories: &[norn_host::AttachmentAdvisory], link: &str) -> bool {
    advisories.iter().any(|advisory| {
        matches!(
            advisory, norn_host::AttachmentAdvisory::SymlinkSkipped { path } if path == link
        )
    })
}

/// Hold a from-zero build at `held`, make `change` to the vault, and answer
/// the advisories at Ready beside the links-only re-walks the build ran.
///
/// A `held` of [`LoadingBoundary::LinkHealthChunk`] makes the change while
/// Relations judges links, so the build's last requeue is the one that takes
/// it.
fn advisories_after_a_change_at(
    fixture: &Fixture,
    held: LoadingBoundary,
    paths: &[&str],
    change: impl FnOnce(&Path),
) -> (Vec<norn_host::AttachmentAdvisory>, u64) {
    let relations = held == LoadingBoundary::LinkHealthChunk;
    let probe = Probe::new(if relations {
        vec![held, LoadingBoundary::Published(Step::Relations)]
    } else {
        vec![held]
    });
    let ops = fixture.ops(probe.clone());
    let account = ops.account();
    let host = fixture.host_over(ops, norn_host::READ_SETTLE_BOUND);
    let _release = Release(&probe);
    let _demand = host.demand(&name()).unwrap();
    probe.wait(held);
    probe.change(paths, || change(&fixture.root));
    probe.release();
    if relations {
        probe.wait(LoadingBoundary::Published(Step::Relations));
        probe.release();
    }
    ready(&host);
    let advisories = host.inspect(&name()).unwrap().advisories;
    (advisories, account.read().link_rewalks)
}

#[test]
fn a_link_removed_from_a_cut_list_recovers_the_link_the_bound_dropped() {
    let fixture = Fixture::new("requeue-link-overflow");
    std::fs::create_dir_all(fixture.root.join("a")).unwrap();
    for n in 0..=16 {
        std::os::unix::fs::symlink(
            fixture.root.join("doc00.md"),
            fixture.root.join(format!("a/x{n:02}.md")),
        )
        .unwrap();
    }
    let (advisories, rewalks) = advisories_after_a_change_at(
        &fixture,
        LoadingBoundary::StepComplete(Step::Content),
        &["a/x03.md"],
        |root| {
            std::fs::remove_file(root.join("a/x03.md")).unwrap();
            std::fs::write(root.join("a/x03.md"), "# Now a file\n").unwrap();
        },
    );
    assert!(!advises_link(&advisories, "a/x03.md"), "{advisories:?}");
    assert!(advises_link(&advisories, "a/x16.md"), "{advisories:?}");
    assert_eq!(rewalks, 1, "only a hole in a cut list re-walks the vault");
    assert_eq!(advisories, reference_advisories(&fixture));
}

#[test]
fn a_fact_during_step_four_rejudges_its_reach() {
    for change in ["create", "delete", "heading", "folder", "path-delete"] {
        assert_step_four_rejudges_its_reach(change);
    }
}

fn assert_step_four_rejudges_its_reach(change: &str) {
    let fixture = Fixture::new("relations-requeue");
    fixture.add(
            "source.md",
            "[[created]]\n[[target#Before]]\n[relative](target.md#Before)\n[folder](/folder/inside.md)\n[path](/asset.png)\n",
        );
    fixture.add("target.md", "# Before\n");
    fixture.add("folder/inside.md", "# Inside\n");
    fixture.add("asset.png", "asset");
    let probe = Probe::new([
        LoadingBoundary::LinkHealthChunk,
        LoadingBoundary::Published(Step::Relations),
    ]);
    let ops = fixture.ops(probe.clone());
    let account = ops.account();
    let host = fixture.host_over(ops, norn_host::READ_SETTLE_BOUND);
    let _release = Release(&probe);
    let _demand = host.demand(&name()).unwrap();
    probe.wait(LoadingBoundary::LinkHealthChunk);
    probe.change(
        match change {
            "create" => &["created.md"],
            "folder" => &["folder", "moved"],
            "path-delete" => &["asset.png"],
            _ => &["target.md"],
        },
        || match change {
            "create" => fixture.add("created.md", "# Created\n[[created#Absent]]\n[[absent]]\n"),
            "delete" => std::fs::remove_file(fixture.root.join("target.md")).unwrap(),
            "folder" => {
                std::fs::rename(fixture.root.join("folder"), fixture.root.join("moved")).unwrap()
            }
            "path-delete" => std::fs::remove_file(fixture.root.join("asset.png")).unwrap(),
            _ => fixture.add("target.md", "# After\n[[target#Absent]]\n[[absent]]\n"),
        },
    );
    probe.release();
    probe.wait(LoadingBoundary::Published(Step::Relations));
    let n = account.read().requeued_roots;
    assert!(
        n > 0,
        "{change} must requeue before Relations: requeued_roots = {n}"
    );
    let shape = ValidateParams::new(address());
    let early = host.validate(&shape);
    assert_answered(early.as_ref().map(|_| ()).map_err(Clone::clone), &probe);
    let early = early.unwrap();
    probe.release();
    ready(&host);
    assert_eq!(
        json!(early.answer.report),
        json!(host.validate(&shape).unwrap().answer.report)
    );
    drop(host);
    project(&fixture.store_path(), &fixture.root)
        .assert_equivalent(&from_scratch(&fixture, "reference"), change);
}

/// A build's requeue calls and takes, counted at their own boundaries rather
/// than by the evidence counters `requeue` keeps, so a test can hold those
/// counters to an independent count. Each caller marks a call before calling,
/// outside `requeue`, so how `requeue` takes cannot change the call count.
#[derive(Default)]
struct RequeueCount {
    calls: std::sync::atomic::AtomicU64,
    takes: std::sync::atomic::AtomicU64,
}

impl RequeueCount {
    /// Count `boundary`, returning how many takes began before it.
    fn count(&self, boundary: LoadingBoundary) -> u64 {
        use std::sync::atomic::Ordering;
        match boundary {
            LoadingBoundary::RequeueCalled => {
                self.calls.fetch_add(1, Ordering::SeqCst);
                self.takes.load(Ordering::SeqCst)
            }
            LoadingBoundary::RequeueStarted => self.takes.fetch_add(1, Ordering::SeqCst),
            _ => self.takes.load(Ordering::SeqCst),
        }
    }
    fn read(&self) -> (u64, u64) {
        use std::sync::atomic::Ordering;
        (
            self.calls.load(Ordering::SeqCst),
            self.takes.load(Ordering::SeqCst),
        )
    }
}

impl LoadingProbe for RequeueCount {
    fn at(&self, boundary: LoadingBoundary) {
        self.count(boundary);
    }
}

/// Keeps a fact pending at every requeue call of the build, and lands facts
/// on both sides of each take's read:
///
/// - the first content page seeds `hot`, so the first call has a fact;
/// - inside every take, before it reads, `hot` is rewritten `per_take` times,
///   so a take that loops would never run out of facts;
/// - after every take, past its read and commit, `hot` is rewritten once, a
///   fact only the next call or the reconcile can carry into the store;
/// - once Structure publishes, past every ordinary read of `hot`, it is
///   rewritten once, so a take still runs after no ordinary pass would read
///   `hot` again and the fact it leaves can only reach the store as a fact;
/// - once Relations publishes, past its closing take, `late` is rewritten, a
///   fact only the reconcile can carry.
///
/// Each rewrite waits for the watcher to accept it. Writing inside takes stops
/// after `cap` takes, so a build that takes again within one requeue ends and
/// fails its assertions instead of running forever.
///
/// Those waits are the build's own time: the writer runs on the build thread,
/// and each rewrite is a report and a settle sentinel through the backend.
/// inotify answers both in well under a millisecond; FSEvents on a hosted
/// macOS runner took about 45 ms per rewrite once the runner had been busy for
/// a few minutes, so the writer's 484 rewrites alone outlasted the 20 s Ready
/// bound and the build was dropped mid-rewrite (NORN-586). Ready's bound
/// therefore grows by [`REWRITE_ALLOWANCE`] per rewrite the writer makes, while
/// each rewrite keeps its own 20 s wait, so a lost report still fails on the
/// rewrite that lost it.
struct HotWriter {
    hot: PathBuf,
    late: PathBuf,
    per_take: u64,
    cap: u64,
    accepted: AcceptedRoots,
    version: std::sync::atomic::AtomicU64,
    count: RequeueCount,
}

/// Ready's bound for a build holding a [`HotWriter`]: the ordinary bound, plus
/// a little over twice the measured macOS cost of each rewrite.
const REWRITE_ALLOWANCE: Convergence =
    Convergence::new(BUDGET.work(), Duration::from_millis(100), BUDGET.probe());

impl HotWriter {
    /// The rewrites a build making `calls` requeue calls receives: a burst at
    /// the canonical page and at each call's start, one after each call, and
    /// one at each of Structure's and Relations' publication.
    fn rewrites_for(&self, calls: u64) -> usize {
        let rewrites = self.per_take + calls * (self.per_take + 1) + 2;
        usize::try_from(rewrites).unwrap_or(usize::MAX)
    }
    fn rewrite(&self, path: &Path, times: u64) {
        use std::sync::atomic::Ordering;
        for _ in 0..times {
            self.accepted.change(&[path.to_path_buf()], || {
                let version = self.version.fetch_add(1, Ordering::SeqCst) + 1;
                std::fs::write(path, format!("# Version {version}\n")).unwrap();
            });
        }
    }
}

impl LoadingProbe for HotWriter {
    fn authority(&self, authority: &norn_fs::watch::BuildAuthority) {
        self.accepted.keep(authority);
    }
    fn at(&self, boundary: LoadingBoundary) {
        use std::sync::atomic::Ordering;
        let began = self.count.count(boundary);
        match boundary {
            LoadingBoundary::CanonicalPage if self.version.load(Ordering::SeqCst) == 0 => {
                self.rewrite(&self.hot, self.per_take)
            }
            LoadingBoundary::RequeueStarted if began < self.cap => {
                self.rewrite(&self.hot, self.per_take)
            }
            LoadingBoundary::Requeued if began <= self.cap => self.rewrite(&self.hot, 1),
            LoadingBoundary::Published(Step::Structure) => self.rewrite(&self.hot, 1),
            LoadingBoundary::Published(Step::Relations) => self.rewrite(&self.late, 1),
            _ => {}
        }
    }
}

/// The requeue calls a from-zero build of `fixture`'s tree makes with nothing
/// written during it, after checking the build's evidence counts each of them
/// once and took nothing.
fn quiet_requeue_calls(fixture: &Fixture) -> u64 {
    let dirs = ConfigDirs::new(
        fixture.scratch.join("quiet-config"),
        fixture.scratch.join("quiet-data"),
    )
    .unwrap();
    let count = Arc::new(RequeueCount::default());
    let ops = ProductionEntryOps::new(dirs, ProductionPolicy::new(2, 2).unwrap())
        .with_loading_probe(count.clone());
    let account = ops.account();
    {
        let host = fixture.host_over(ops, norn_host::READ_SETTLE_BOUND);
        let _demand = host.demand(&name()).unwrap();
        ready(&host);
    }
    let spent = account.read();
    let (calls, takes) = count.read();
    assert!(calls > 0, "a quiet build makes requeue calls");
    assert_eq!(takes, 0, "a quiet build takes nothing");
    assert_eq!(
        spent.requeue_calls, calls,
        "the evidence counts each quiet requeue call once"
    );
    assert_eq!(spent.requeue_takes, 0, "the evidence counts no quiet take");
    calls
}

/// Each requeue takes once. A build's requeue calls are bounded by
/// the vault's shape, so a writer that keeps a fact pending at every call
/// adds no call, and each call makes exactly the one take; and no fact is
/// lost, whether it lands before a take's read, after it, or after Relations'
/// closing take, so the store reaching `Ready` equals a from-scratch build of
/// the last bytes.
#[test]
fn a_writer_inside_every_take_never_outnumbers_the_requeue_calls() {
    const PER_TAKE: u64 = 4;
    const CAP: u64 = 400;
    let fixture = Fixture::new("hot-writer");
    let quiet = quiet_requeue_calls(&fixture);
    let writer = Arc::new(HotWriter {
        hot: fixture.root.join("doc00.md"),
        late: fixture.root.join("doc01.md"),
        per_take: PER_TAKE,
        cap: CAP,
        accepted: AcceptedRoots::new(fixture.root.clone()),
        version: std::sync::atomic::AtomicU64::new(0),
        count: RequeueCount::default(),
    });
    let ops = fixture.ops(writer.clone());
    let account = ops.account();
    let host = fixture.host_over(ops, norn_host::READ_SETTLE_BOUND);
    {
        let _demand = host.demand(&name()).unwrap();
        // Sized for as many calls as the quiet build made. A build that calls
        // more often fails here or at the `calls <= quiet` assertion below.
        ready_within(
            &host,
            REWRITE_ALLOWANCE.budget_for(writer.rewrites_for(quiet)),
        );
    }
    let spent = account.read();
    let (calls, takes) = writer.count.read();
    let facts = spent.build_facts_recorded;
    eprintln!(
        "quiet calls {quiet}; calls {calls} (evidence {}), takes {takes} (evidence {}), \
         facts accepted {facts}",
        spent.requeue_calls, spent.requeue_takes
    );
    // Pulling the hot document ahead takes it out of the ordinary passes, so
    // they can page fewer chunks than the quiet build's, never more.
    assert!(
        calls <= quiet,
        "the writer raised the requeue calls from {quiet} to {calls}"
    );
    assert_eq!(
        spent.requeue_calls, calls,
        "the evidence counts each requeue call once"
    );
    assert!(
        takes <= calls,
        "{takes} takes outnumber {calls} requeue calls"
    );
    assert_eq!(takes, calls, "a call left the fact pending at it untaken");
    assert_eq!(
        spent.requeue_takes, takes,
        "the evidence counts each completed take once"
    );
    assert!(
        facts >= 4 * calls,
        "{facts} facts accepted do not outrun {calls} requeue calls"
    );
    drop(host);
    project(&fixture.store_path(), &fixture.root).assert_equivalent(
        &from_scratch(&fixture, "reference"),
        "a writer inside and after every take",
    );
}

/// A take publishes only what it read. A path renamed and recreated
/// after Relations' closing take read it, before that take publishes, stays
/// outstanding: Gets of both names and a Find wait for `Ready` instead of
/// answering with the bytes the take read, while a Get the facts do not touch
/// is served; and the store at `Ready` equals a from-scratch build.
#[test]
fn a_rename_after_a_takes_read_waits_for_ready() {
    let fixture = Fixture::new("rename-after-take-read");
    let probe = Probe::new([
        LoadingBoundary::StepComplete(Step::Structure),
        LoadingBoundary::RequeueStarted,
        LoadingBoundary::RequeueCommitted,
        LoadingBoundary::Published(Step::Relations),
        LoadingBoundary::Reconciling,
    ]);
    // Count the early-answer check, queuing, the untouched Get,
    // the reconcile boundary and the three answers received in turn.
    let host = fixture.host_bound(probe.clone(), BUDGET.dominating(7).work());
    std::thread::scope(|scope| {
        let _release = Release(&probe);
        let _demand = host.demand(&name()).unwrap();
        probe.wait(LoadingBoundary::StepComplete(Step::Structure));
        // A fact pending for Relations' closing take to take.
        probe.change(&["first.md"], || {
            fixture.add("first.md", "# Before take\n");
        });
        probe.release();
        // Inside that take, before it reads: the bytes the take derives.
        probe.wait(LoadingBoundary::RequeueStarted);
        probe.change(&["first.md"], || {
            fixture.add("first.md", "# During take\n");
        });
        probe.release();
        // Past the take's read and commit, before it publishes.
        probe.wait(LoadingBoundary::RequeueCommitted);
        probe.change(&["first.md", "moved.md"], || {
            std::fs::rename(fixture.root.join("first.md"), fixture.root.join("moved.md")).unwrap();
            norn_fs::watch::settle_prior_changes(fixture.scratch.root(), BUDGET.work()).unwrap();
        });
        probe.change(&["first.md"], || {
            fixture.add("first.md", "# Recreated\n[[moved]] #newtag\n");
        });
        probe.release();
        probe.wait(LoadingBoundary::Published(Step::Relations));
        let start = host.read_evidence().settle_waits;
        let first = spawn_get(scope, &host, get("/first"));
        let moved = spawn_get(scope, &host, get("/moved"));
        let all = spawn_find(scope, &host, find());
        let early = first.recv_timeout(Duration::from_millis(300));
        assert!(
            early.is_err(),
            "a Get of the recreated path answered early: {early:?}"
        );
        waits(&host, start + 3);
        assert!(
            moved.try_recv().is_err(),
            "a Get of the renamed path answered early"
        );
        assert!(all.try_recv().is_err(), "a Find answered early");
        // An untouched Get does not wait.
        assert_answered(get_while_held(scope, &host, get("/doc02")), &probe);
        probe.release();
        probe.wait(LoadingBoundary::Reconciling);
        assert!(first.try_recv().is_err());
        assert!(moved.try_recv().is_err());
        assert!(all.try_recv().is_err());
        probe.release();
        let first = first.recv_timeout(BUDGET.work()).unwrap().unwrap();
        let moved = moved.recv_timeout(BUDGET.work()).unwrap().unwrap();
        let first = serde_json::to_string(&first.answer.report).unwrap();
        let moved = serde_json::to_string(&moved.answer.report).unwrap();
        assert!(first.contains("Recreated"), "/first answered {first}");
        assert!(moved.contains("During take"), "/moved answered {moved}");
        assert_answered(all.recv_timeout(BUDGET.work()).unwrap(), &probe);
    });
    ready(&host);
    drop(host);
    project(&fixture.store_path(), &fixture.root).assert_equivalent(
        &from_scratch(&fixture, "reference"),
        "a rename and recreate after a take's read",
    );
}

/// A field Find that waits from Names is woken and answered by the end of
/// Content, equal to its Ready answer.
///
/// The host's read bound equals the combined budgets of the three waits
/// that the read can span. The assertions check publication order.
#[test]
fn a_field_find_waiting_from_names_is_answered_at_content() {
    let fixture = Fixture::new("early-waiting-field-find");
    let probe = Probe::new([
        LoadingBoundary::StepComplete(Step::Names),
        LoadingBoundary::StepComplete(Step::Content),
    ]);
    let host = fixture.host_bound(probe.clone(), BUDGET.work() * 3);
    let early = std::thread::scope(|scope| {
        let _release = Release(&probe);
        let _demand = host.demand(&name()).unwrap();
        probe.wait(LoadingBoundary::StepComplete(Step::Names));
        let waiting = spawn_find(scope, &host, ranked("7"));
        waits(&host, 1);
        assert!(
            waiting.try_recv().is_err(),
            "a field Find waits for content"
        );
        probe.release();
        probe.wait(LoadingBoundary::StepComplete(Step::Content));
        let early = waiting.recv_timeout(BUDGET.work()).unwrap();
        assert_answered(early.as_ref().map(|_| ()).map_err(Clone::clone), &probe);
        probe.release();
        early
    });
    ready(&host);
    assert_exact!("a waiting field Find", &early, &host.find(&ranked("7")));
}

/// Shared multi-boundary probe walking Names -> Content -> Structure ->
/// Relations -> FullTextBatch -> FullTextComplete -> Ready on one host,
/// verifying every verb opens at its exact capability boundary, equals Ready,
/// continues cursors across Ready, and opens each document once.
#[test]
fn every_loading_boundary_opens_its_verbs_and_matches_ready() {
    let fixture = Fixture::new("early-all-boundaries");
    let _recording = norn_fs::reads::record_files();
    let probe = Probe::watching(
        [
            LoadingBoundary::StepComplete(Step::Names),
            LoadingBoundary::StepComplete(Step::Content),
            LoadingBoundary::StepComplete(Step::Structure),
            LoadingBoundary::Published(Step::Relations),
            LoadingBoundary::FullTextBatch,
            LoadingBoundary::Published(Step::FullTextComplete),
        ],
        Some(fixture.derived()),
    );
    let ops = fixture.ops(probe.clone());
    let account = ops.account();
    let host = fixture.host_over(ops, Duration::from_millis(200));

    let paged = find()
        .with_sort(norn_wire::Sort::new(
            norn_wire::SortKey::path(),
            norn_wire::Direction::Ascending,
        ))
        .with_limit(2);
    let structure_shapes = [
        find().with_predicates([Predicate::tag("group0")]),
        find().with_predicates([Predicate::links_to(target("doc01"))]),
        find().with_predicates([Predicate::resolves(target("doc01"))]),
        find().with_columns([Column::path(), Column::headings()]),
        find().with_columns([Column::path(), Column::body()]),
    ];
    let links = find().with_columns([Column::path(), Column::links(), Column::findings()]);
    let broken = find().with_predicates([Predicate::has_finding(FindingKind::Broken)]);
    let validate_shapes = [
        ValidateParams::new(address()),
        ValidateParams::new(address()).with_kinds([FindingKind::Broken]),
        ValidateParams::new(address()).with_predicates([Predicate::path("first.md")]),
        ValidateParams::new(address()).summarized(),
    ];
    let search = SearchParams::new(address(), "Title");
    let filtered = SearchParams::new(address(), "Body")
        .with_predicates([Predicate::tag("group1")])
        .with_columns([Column::path(), Column::fields()]);
    let matching = find().with_predicates([Predicate::matches("Title")]);

    let (
        content_find,
        first_page,
        unknown,
        struct_answers,
        struct_get,
        struct_links,
        rel_broken,
        rel_get,
        rel_links,
        rel_validates,
        ft_search,
        ft_filtered,
        ft_matching,
    ) = std::thread::scope(|_| {
        let _release = Release(&probe);
        let _demand = host.demand(&name()).unwrap();

        // 1. Names complete: field Find still refuses StillIndexing. This host's
        //    bound is short, so no read here waits across a step's work.
        probe.wait(LoadingBoundary::StepComplete(Step::Names));
        assert_still_indexing(&host.find(&ranked("7")).unwrap_err());
        probe.release();

        // 2. Content complete: field Find opens, cursor order & unknown key work,
        //    structure shapes still refuse StillIndexing.
        probe.wait(LoadingBoundary::StepComplete(Step::Content));
        let content_find = host.find(&ranked("7")).unwrap();
        let first_page = host.find(&paged).unwrap();
        let reordered = find()
            .with_after(first_page.answer.report.page.next.clone().unwrap())
            .with_sort(norn_wire::Sort::new(
                norn_wire::SortKey::field("rank"),
                norn_wire::Direction::Descending,
            ));
        assert_eq!(
            host.find(&reordered).unwrap_err().code(),
            &ReasonCode::VaultCursorOrderChanged
        );
        let unknown = host.find(&unknown_key()).unwrap();
        assert_still_indexing(&host.find(&structure_shapes[0]).unwrap_err());
        probe.release();

        // 3. Structure complete: Get and structure shapes open (links/findings loading),
        //    HasFinding and Validate still refuse StillIndexing.
        probe.wait(LoadingBoundary::StepComplete(Step::Structure));
        let struct_answers: Vec<_> = structure_shapes
            .iter()
            .map(|shape| host.find(shape).unwrap())
            .collect();
        let struct_get = host.get(&get("first")).unwrap();
        let struct_links = host.find(&links).unwrap();
        assert_still_indexing(&host.find(&broken).unwrap_err());
        assert_still_indexing(&host.validate(&validate_shapes[0]).unwrap_err());
        probe.release();

        // 4. Relations published: HasFinding, full link health, and Validate open.
        probe.wait(LoadingBoundary::Published(Step::Relations));
        let rel_broken = host.find(&broken).unwrap();
        let rel_get = host.get(&get("first")).unwrap();
        let rel_links = host.find(&links).unwrap();
        let rel_validates: Vec<_> = validate_shapes
            .iter()
            .map(|shape| host.validate(shape).unwrap())
            .collect();
        probe.release();

        // 5. FullTextBatch: Validate stands, Search & Find(matches) still refuse.
        probe.wait(LoadingBoundary::FullTextBatch);
        assert_answered(host.validate(&validate_shapes[0]), &probe);
        assert_still_indexing(&host.search(&search).unwrap_err());
        assert_still_indexing(&host.find(&matching).unwrap_err());
        probe.release();

        // 6. FullTextComplete: Search & Find(matches) open.
        probe.wait(LoadingBoundary::Published(Step::FullTextComplete));
        let ft_search = host.search(&search).unwrap();
        let ft_filtered = host.search(&filtered).unwrap();
        let ft_matching = host.find(&matching).unwrap();
        probe.release();

        (
            content_find,
            first_page,
            unknown,
            struct_answers,
            struct_get,
            struct_links,
            rel_broken,
            rel_get,
            rel_links,
            rel_validates,
            ft_search,
            ft_filtered,
            ft_matching,
        )
    });

    ready(&host);
    assert!(probe.loading_paths().is_empty());
    assert_eq!(account.read().from_zero_builds, 1);
    assert_eq!(account.read().document_opens, DOCUMENTS + 1);
    assert_eq!(account.read().construction_publications, 5);

    assert!(warming(&content_find.answer.reading.trust));
    assert_eq!(
        content_find.answer.report,
        host.find(&ranked("7")).unwrap().answer.report
    );
    let ready_unknown = host.find(&unknown_key()).unwrap();
    assert!(!unknown.answer.unsatisfied.is_empty());
    assert_eq!(
        (unknown.answer.unsatisfied, unknown.answer.report),
        (
            ready_unknown.answer.unsatisfied,
            ready_unknown.answer.report
        )
    );
    let cursor = first_page.answer.report.page.next.clone().unwrap();
    let continued = host.find(&paged.clone().with_after(cursor)).unwrap();
    assert!(
        continued
            .answer
            .report
            .page
            .moved
            .contains(&norn_wire::Moved::Generation)
    );
    assert_eq!(
        host.find(&paged.with_limit(4))
            .unwrap()
            .answer
            .report
            .page
            .rows[2..],
        continued.answer.report.page.rows[..]
    );

    for (shape, early) in structure_shapes.iter().zip(struct_answers) {
        assert!(warming(&early.answer.reading.trust));
        assert_eq!(host.find(shape).unwrap().answer.report, early.answer.report);
    }
    let ready_get = host.get(&get("first")).unwrap();
    let ready_links = host.find(&links).unwrap();
    assert_eq!(
        struct_get.answer.reading.epoch,
        ready_get.answer.reading.epoch
    );
    assert_eq!(
        json!(&struct_get.answer.report),
        relations_loading(json!(&ready_get.answer.report))
    );
    assert_eq!(
        json!(&struct_links.answer.report),
        relations_loading(json!(&ready_links.answer.report))
    );
    assert_ne!(
        json!(&struct_get.answer.report),
        json!(&ready_get.answer.report)
    );

    assert_eq!(
        host.find(&broken).unwrap().answer.report,
        rel_broken.answer.report
    );
    assert_eq!(rel_get.answer.report, ready_get.answer.report);
    assert_eq!(rel_links.answer.report, ready_links.answer.report);
    for (shape, early) in validate_shapes.iter().zip(rel_validates) {
        assert!(warming(&early.answer.reading.trust));
        let ready_v = host.validate(shape).unwrap();
        assert_eq!(json!(&early.answer.report), json!(&ready_v.answer.report));
    }

    assert!(!ft_search.answer.report.page.rows.is_empty());
    for (early, params) in [(&ft_search, &search), (&ft_filtered, &filtered)] {
        assert!(warming(&early.answer.reading.trust));
        assert_eq!(
            json!(&early.answer.report),
            json!(&host.search(params).unwrap().answer.report)
        );
    }
    assert_eq!(
        host.find(&matching).unwrap().answer.report,
        ft_matching.answer.report
    );
}

/// Unsupported shapes (`count`, `describe`, `preview`, `begin_read`) refuse
/// immediately without consuming settle waits; writes queue behind Ready; and
/// waiting reads honor the shared settle deadline and count settle expiries.
#[test]
fn unsupported_shapes_writes_and_deadline_refusals() {
    let fixture = Fixture::new("early-unsupported-and-deadline");
    let bound = Duration::from_millis(300);
    let probe = Probe::new([
        LoadingBoundary::StepComplete(Step::Names),
        LoadingBoundary::StepComplete(Step::Structure),
    ]);
    let host = fixture.host_bound(probe.clone(), bound);
    let change = |mode| {
        SetParams::new(
            address(),
            mode,
            WriteTarget::path(DocumentPath::new("doc03.md").unwrap()),
            vec![FieldChange::set("rank", AuthoredValue::string("33"))],
        )
    };
    let pending = std::thread::scope(|_| {
        let _release = Release(&probe);
        let _demand = host.demand(&name()).unwrap();
        probe.wait(LoadingBoundary::StepComplete(Step::Names));
        let expiries = host.read_evidence().settle_expiries;
        let began = Instant::now();
        assert_still_indexing(&host.find(&ranked("1")).unwrap_err());
        let waited = began.elapsed();
        assert!(
            waited >= bound && waited < bound + Duration::from_secs(2),
            "{waited:?}"
        );
        assert_eq!(host.read_evidence().settle_expiries, expiries + 1);
        probe.release();

        probe.wait(LoadingBoundary::StepComplete(Step::Structure));
        let waits_before = host.read_evidence().settle_waits;
        let began = Instant::now();
        for refusal in [
            host.count(&CountParams::new(address())).unwrap_err(),
            host.describe(&DescribeParams::new(address())).unwrap_err(),
            host.set(change(ApplyMode::Preview))
                .unwrap()
                .wait()
                .unwrap_err(),
            host.repair(norn_wire::RepairParams::new(address(), ApplyMode::Preview))
                .map_or_else(|r| r, |p| p.wait().unwrap_err()),
        ] {
            assert_eq!(refusal.code(), &ReasonCode::HostEntryNotReady);
        }
        assert!(host.begin_read(&name()).is_err());
        assert!(began.elapsed() < Duration::from_secs(2));
        assert_eq!(host.read_evidence().settle_waits, waits_before);

        let pending = host.set(change(ApplyMode::Apply)).unwrap();
        assert!(
            std::fs::read_to_string(fixture.root.join("doc03.md"))
                .unwrap()
                .contains("rank: 3\n")
        );
        probe.release();
        pending
    });
    assert!(matches!(
        pending.wait().unwrap().report,
        norn_wire::ApplyReport::Applied { .. }
    ));
    let written = std::fs::read_to_string(fixture.root.join("doc03.md")).unwrap();
    assert!(written.contains("33") && !written.contains("rank: 3\n"));
}

/// **An attach that proceeds across a version change says so in every
/// answer read from it until it first stands `Ready`**, early reads of its
/// from-zero build included: each carries the `version_transition` answer
/// advisory naming both builds. An answer read once it stands `Ready`
/// carries none.
#[test]
fn early_answers_carry_the_version_transition_until_ready() {
    let fixture = Fixture::new("early-version-transition");
    let previous = "0.1.0+aaaaaaaa";
    let mut record = norn_config::transitions::Record::new(VaultRoot::new(&fixture.root).unwrap());
    record.activated = Some(previous.to_string());
    norn_config::transitions::mutate(&fixture.dirs, |ledger| {
        ledger.insert(name(), record);
        Ok(())
    })
    .unwrap();
    let construction = Probe::new([
        LoadingBoundary::StepComplete(Step::Names),
        LoadingBoundary::CanonicalPage,
        LoadingBoundary::TargetReady,
    ]);
    // The early Get spans queuing, TargetReady and its answer.
    let host = fixture.host_bound(construction.clone(), BUDGET.dominating(3).work());
    let notice = norn_wire::AnswerAdvisory::version_transition(
        previous,
        norn_host::UNNAMED_BUILD,
        norn_wire::TransitionDirection::Downgrade,
    );
    std::thread::scope(|scope| {
        let _release = Release(&construction);
        let _demand = host.demand(&name()).unwrap();
        construction.wait(LoadingBoundary::StepComplete(Step::Names));
        construction.release();
        construction.wait(LoadingBoundary::CanonicalPage);
        let held = spawn_get(scope, &host, get("/first"));
        waits(&host, 1);
        construction.release();
        construction.wait(LoadingBoundary::TargetReady);
        let early = held
            .recv_timeout(BUDGET.work())
            .unwrap()
            .unwrap_or_else(|refusal| panic!("the early read refused: {refusal:?}"));
        assert!(warming(&early.answer.reading.trust), "an early answer");
        assert_eq!(early.answer.advisories, std::slice::from_ref(&notice));
        construction.release();
    });
    ready(&host);
    let answered = host.get(&get("/first")).unwrap();
    assert!(
        answered.answer.advisories.is_empty(),
        "{:?}",
        answered.answer.advisories
    );
}
