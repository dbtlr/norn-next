//! A generated vault, and a real host attached over it.
//!
//! The measurement suites in this crate share one composition: a
//! `norn-fixtures` tree on disk, a serving registry naming it, production entry
//! operations over machine-local directories beside it, and a [`Host`] that
//! attaches the pair. What each suite adds is what it measures — derivation
//! counters, the peak resident set of the process that attached, a slope over a
//! long run — so the composition itself lives here once.
//!
//! **The tree is generated at a fixed seed and the profiles are named**, so a
//! reading differs between two runs by the subject and never by the corpus.
//!
//! A generated tree carries no vault schema, because a schema is a vault's own
//! declaration rather than part of the corpus a generator draws. A vault with
//! none attaches under the empty declaration and carries an advisory that it
//! declares nothing, so [`Vault::generate`] writes the minimal schema beside
//! the tree: every suite here then attaches a vault that declares one, and
//! reads no advisory it did not arrange.
//!
//! **A host built here settles the tree's prior writes first.** On macOS a
//! fixture written just before attachment can reach FSEvents after the
//! attachment's history marker, and the heal it starts would be counted beside
//! whatever the case measures. Every host this module builds waits for those
//! writes to pass through first, so a case writes its fixture, asks for the
//! host, and needs no barrier of its own. A write made after the host is built
//! is the case's to settle. A suite that counts nothing and builds hosts by the
//! hundred takes an [`Vault::unmeasured`] view instead, whose hosts skip the
//! barrier and refuse to hand out an account.
//!
//! Each binary that compiles this module uses part of it — the child harnesses
//! adopt a tree the parent generated rather than generating one — so an unused
//! remainder in any of them is the layout rather than a defect.
#![allow(dead_code)]
#![allow(clippy::disallowed_methods)] // Harness scaffolding: this suite's own generated tree.

pub mod read;

use std::ffi::OsStr;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use norn_config::ConfigDirs;
use norn_config::registry::{Entry, SchemaSource, VaultRoot};
use norn_fixtures::Profile;
use norn_host::{
    DemandLease, Host, LifecyclePolicy, ProductionEntryOps, ProductionPolicy, RegistryRead,
    SemanticEngines,
};
#[cfg(feature = "induced-failure")]
use norn_host::{EvidenceReading, JobEvidence};
use norn_store::{DocumentPath, Store, StoredDocument, StoredPathOrder};
use norn_testkit::isolation::{self, Lease};
use norn_testkit::wait::{Budget, Observed, wait_until, wait_until_with_interval};
use norn_wire::{
    ErrorDetail, ErrorEnvelope, NotReady, ReasonCode, ReloadParams, TrustState, UntrustedReason,
    VaultAddress, VaultName,
};

/// Put `entries` in the registry file under `dirs`, as a registration does: a
/// host records its writes in the audit history that file names. An entry the
/// file already holds keeps its audit settings.
pub fn register(dirs: &ConfigDirs, entries: &[Entry]) {
    norn_config::registry::mutate(dirs, |registry| {
        for entry in entries {
            if registry.get(&entry.name).is_some() {
                registry.amend(entry.clone());
            } else {
                registry.insert(entry.clone());
            }
        }
        Ok(())
    })
    .expect("the registry file");
}

/// The seed every generated tree is drawn at. One value, so two readings
/// differ by the profile alone.
pub const SEED: u64 = 7;

/// The vault the registry names. One entry per host, so the name is fixed.
const VAULT_NAME: &str = "notes";

/// The in-vault schema attachment pins.
pub const SCHEMA: &[u8] = b"version: 1\n";

/// How long a suite waits for an attachment to converge.
///
/// A runaway bound rather than a bar on speed: an attachment approaching this
/// is stuck, not slow, and how long one takes is a clock these lanes do not
/// read. It sits below the deadline the process harness gives a child that
/// attaches, so a stuck attach fails here — naming the state it was last seen
/// in — rather than being killed from outside with nothing to say.
pub const READY_LIMIT: Duration = Duration::from_secs(240);

/// How long one look at an entry's published state may take.
///
/// A look is a lock and a label, so this bound separates a machine that has
/// stopped answering from a condition that has not arrived: the work bound each
/// caller passes says how long a condition may take, and this says nothing
/// about that.
///
/// The cost of that look is a fact about the host, not about any one suite, so
/// it is stated once for the whole crate: a bound that turns out too tight
/// under load moves in one place and every suite relaxes with it. A suite that
/// takes a single look outside a wait reads it directly and bounds that look
/// with it, so the same bound separates the same two things either way.
///
/// A probe that opens [`Vault::store`] and reads rows is bounded with this
/// too: the store runs in WAL mode, so the open and its snapshot read the last
/// commit without waiting behind a changeset the host is writing.
pub const STATE_PROBE: Duration = Duration::from_millis(250);

/// The budget a wait on an entry's published state obeys, under the caller's
/// own runaway bound.
///
/// Every such wait in this crate's suites is one shape — ask the host what the
/// entry publishes, stop when it says what the case is about — so the pair of
/// bounds is composed once here and the call sites differ only in the runaway
/// bound they declare. The suites that reach it for this alone compile the
/// module for it; nothing else about them is shared.
pub fn state_budget(limit: Duration) -> Budget {
    Budget::new(limit, STATE_PROBE)
}

/// How long one look that asks the host for a read may take.
///
/// A read that meets an entry taking in a change waits for it to settle, up to
/// [`norn_host::READ_SETTLE_BOUND`], and answers or refuses when it does, so a
/// look at a read is a state look past that wait. A wait whose probe reads
/// through the host bounds the probe with this rather than [`STATE_PROBE`]: a
/// read that sat out a changeset in flight is the product working, and only a
/// read that outlasts its own settle bound is a machine that stopped answering.
pub const READ_PROBE: Duration = norn_host::READ_SETTLE_BOUND.saturating_add(STATE_PROBE);

/// The budget a wait whose probe reads through the host obeys, under the
/// caller's own runaway bound.
pub fn read_budget(limit: Duration) -> Budget {
    Budget::new(limit, READ_PROBE)
}

/// How long one look that asks the host for a reload may take.
///
/// A reload admitted over a `Ready` entry answers only once its leg has run: a
/// schema reload heals the whole vault under the new declaration inside that
/// leg and replies as the leg ends, leaving the watcher facts that arrived
/// meanwhile to ordinary reconcile turns. So a look at a reload is a job of an
/// attachment's size, bounded as an attachment converging is, and only a
/// reload that outlasts [`READY_LIMIT`] is a machine that stopped answering.
/// A reload refused at admission answers at once.
pub const RELOAD_PROBE: Duration = READY_LIMIT;

/// The budget a wait whose probe asks the host for a reload obeys, under the
/// caller's own runaway bound.
pub fn reload_budget(limit: Duration) -> Budget {
    Budget::new(limit, RELOAD_PROBE)
}

/// How long an entry nothing demands may sit attached before the host reaps it.
///
/// Longer than any load these suites run, so an attachment is torn down when
/// its host drops and at no other moment. A run that works the host past this
/// holds a demand lease for the whole of it, and this is the second guard
/// behind that one.
pub const IDLE_AFTER: Duration = Duration::from_secs(7200);

/// The file a parent writes beside a generated tree to say it issued the
/// harness run that adopts it.
const TOKEN_FILE: &str = "harness-token";

/// Issue the token for the tree at `root`, and hand back its text.
///
/// **A harness variable alone is not an invitation.** These suites put a child
/// in harness mode with an environment variable naming a tree; the same
/// variable already present in the environment the *parent* runs under would
/// turn every bar here into a harness run that reports an attachment and
/// evaluates nothing. So the parent writes a token inside the tree it generated
/// and passes the same text in a second variable, and the child refuses the
/// role unless the two agree.
pub fn issue_harness_token(root: &Path) -> String {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a clock past the epoch")
        .as_nanos();
    let token = format!(
        "{}-{}-{nanos}",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    );
    std::fs::write(root.join(TOKEN_FILE), &token).expect("write the harness token");
    token
}

/// The root a child adopts, taken only where the token pairs with it.
///
/// Every way the pair can fail to hold is a panic naming what was wrong: a
/// leaked variable names a root with no token beside it, or one whose token is
/// another run's. Falling through to the bars instead is what would let a
/// leaked variable pass a lane having measured nothing.
pub fn accepted_harness_root(root: &OsStr, token_variable: &str) -> PathBuf {
    let root = PathBuf::from(root);
    let issued = std::fs::read_to_string(root.join(TOKEN_FILE)).unwrap_or_else(|e| {
        panic!(
            "this suite was put in harness mode naming {}, and reading the harness token there \
             failed: {e}. The token is what says a parent in this run issued the harness; without \
             it the bars this suite carries would not run at all.",
            root.display()
        )
    });
    let presented = std::env::var(token_variable).unwrap_or_else(|e| {
        panic!(
            "this suite was put in harness mode naming {}, and `{token_variable}` does not carry \
             the token that goes with it: {e}",
            root.display()
        )
    });
    assert_eq!(
        presented.trim(),
        issued.trim(),
        "`{token_variable}` carries a token the tree at {} was not issued, so the harness mode \
         this suite was put in belongs to another run",
        root.display()
    );
    root
}

/// The vault tree, and the machine-local directories a host serves it from.
///
/// Nothing here removes the tree: it is placed under a directory the caller
/// owns — a testkit sandbox, which is removed with the run it belongs to.
pub struct Vault {
    root: PathBuf,
    vault: PathBuf,
    /// Where this view keeps the machine-local directories a host serves the
    /// tree from — the derived store, the maintainer lock, the shadow home.
    ///
    /// It is separate from the tree because **a vault is not its derived
    /// state**: two views over one tree that keep their derived state in two
    /// places are two independent derivations of the same documents, which is
    /// what a comparison of two stores is a comparison of.
    machine: PathBuf,
    name: VaultName,
    /// The case behaviour the tree's root proved when this view was taken,
    /// which is the order an attach opens the derived store under. It is
    /// retained rather than detected at each open, because a suite reads the
    /// store while the root is gone too.
    order: norn_store::StoredPathOrder,
    /// Whether a host built from this view settles the tree's prior writes
    /// before attaching. Only an [`Vault::unmeasured`] view skips it.
    settles: bool,
}

impl Vault {
    /// Generate `profile`'s tree under `root` and write the vault schema
    /// beside it.
    pub fn generate(root: &Path, profile: &str) -> Vault {
        let profile =
            Profile::by_name(profile).unwrap_or_else(|| panic!("no profile named `{profile}`"));
        let vault = root.join("vault");
        norn_fixtures::generate(&profile, SEED, &vault)
            .unwrap_or_else(|e| panic!("generating `{}`: {e}", profile.name));
        std::fs::create_dir_all(vault.join(".norn")).expect("create the vault's schema directory");
        std::fs::write(vault.join(".norn/schema.yaml"), SCHEMA).expect("write the vault schema");
        Vault::adopt(root)
    }

    /// The vault a tree already at `root` names.
    ///
    /// This is the child harness's way in: generation happens in the parent, so
    /// what the child costs is attachment alone.
    pub fn adopt(root: &Path) -> Vault {
        let vault = root.join("vault");
        let order = norn_host::stored_path_order(
            norn_fs::PathNormalizer::detect(&vault)
                .expect("detect the vault's case behaviour")
                .case_sensitivity(),
        );
        Vault {
            root: root.to_path_buf(),
            vault,
            machine: root.to_path_buf(),
            name: VaultName::new(VAULT_NAME).expect("vault name"),
            order,
            settles: true,
        }
    }

    /// The same vault tree, served from a second set of machine-local
    /// directories under `machine`.
    ///
    /// What the two views share is the documents; what neither can see of the
    /// other is a derived row, a maintainer lock or a shadow. So a host attached
    /// through this one derives the tree from zero however much another view
    /// already derived.
    ///
    /// **They are served one at a time.** Each attach takes the maintainer lock
    /// for its own derived directory, and the locks are two, so nothing stops
    /// the two from being attached at once — and the vault is one tree with one
    /// platform watcher subscription apiece, which is the machine-wide service
    /// the suites hold a lease over. A caller attaches one, lets it go, and
    /// attaches the other.
    pub fn beside(&self, machine: &Path) -> Vault {
        Vault {
            root: self.root.clone(),
            vault: self.vault.clone(),
            machine: machine.to_path_buf(),
            name: self.name.clone(),
            order: self.order,
            settles: self.settles,
        }
    }

    /// This view, served by hosts that skip the prior-write barrier.
    ///
    /// The barrier costs one FSEvents round trip per host on macOS. A suite
    /// that builds hundreds of hosts and reads no account pays that for
    /// nothing, so it takes this view. A late heal of its fixture can still
    /// land after attachment, which is why such a host refuses to hand out its
    /// account: a case that counts work builds its host from a settling view.
    pub fn unmeasured(self) -> Vault {
        Vault {
            settles: false,
            ..self
        }
    }

    pub fn name(&self) -> &VaultName {
        &self.name
    }

    pub fn path(&self) -> &Path {
        &self.vault
    }

    pub fn dirs(&self) -> ConfigDirs {
        ConfigDirs::new(self.machine.join("config"), self.machine.join("data"))
            .expect("config directories")
    }

    /// Where the attachment's derived database sits.
    ///
    /// A host never hands out the store it attached, so a suite that reads what
    /// an attachment derived opens the file itself — at the path the config
    /// directories put it, which is the same path the host resolved.
    pub fn database(&self) -> PathBuf {
        self.dirs().derived_dir(&self.name).join("store.sqlite3")
    }

    /// The derived store, opened directly.
    pub fn store(&self) -> Store {
        Store::open(self.database(), self.order, norn_host::DERIVATION_VERSION)
            .expect("open the derived store")
    }

    /// A host serving this vault, holding the real-watcher lease for as long
    /// as it serves.
    ///
    /// **The store page and the changeset are bounded well below the smallest
    /// profile these suites attach**, so every scale commits its heal in units
    /// of the same size. A bound a small vault never reaches is a working set
    /// that grows with the vault up to that bound, and a flatness pair drawn
    /// across it would be measuring the bound rather than the invariant.
    pub fn host(&self) -> ServingHost {
        self.host_under([self.name.clone()])
    }

    /// Compose the measurement worker with explicit bounded maintenance settings.
    pub fn host_with_policy(&self, policy: ProductionPolicy) -> ServingHost {
        self.serve_with_policy([self.name.clone()], None, policy, |ops| ops)
    }

    /// A host serving this vault under `policy`, its production ops composed
    /// by `compose` before the host takes them.
    pub fn host_composed(
        &self,
        policy: ProductionPolicy,
        compose: impl FnOnce(ProductionEntryOps) -> ProductionEntryOps,
    ) -> ServingHost {
        self.serve_with_policy([self.name.clone()], None, policy, compose)
    }

    /// A host serving this vault's root under each of `names`, holding the
    /// real-watcher lease for as long as it serves. More than one name over the
    /// one root is a registry in conflict, which the host parks.
    pub fn host_under(&self, names: impl IntoIterator<Item = VaultName>) -> ServingHost {
        self.serve(names, None, |ops| ops)
    }

    /// A host serving this vault under a registration that reads its schema
    /// from `source` rather than the vault's default.
    pub fn host_reading_schema_from(&self, source: SchemaSource) -> ServingHost {
        self.serve([self.name.clone()], Some(source), |ops| ops)
    }

    /// A host serving this vault that composes the semantic engines, and the
    /// engines it composes.
    pub fn host_with_semantic(&self) -> (ServingHost, Arc<SemanticEngines>) {
        let engines = SemanticEngines::new(self.dirs());
        let host = self.serve([self.name.clone()], None, |ops| {
            ops.with_semantic(Arc::clone(&engines))
        });
        (host, engines)
    }

    /// Where the semantic engine's sidecar sits, beside the derived store.
    pub fn sidecar(&self) -> PathBuf {
        self.dirs().derived_dir(&self.name).join("semantic.sqlite3")
    }

    /// A host serving this vault's root under each of `names`, reading its
    /// schema from `schema_source` where one is given, over the production
    /// ops `compose` makes of the plain ones.
    fn serve(
        &self,
        names: impl IntoIterator<Item = VaultName>,
        schema_source: Option<SchemaSource>,
        compose: impl FnOnce(ProductionEntryOps) -> ProductionEntryOps,
    ) -> ServingHost {
        self.serve_with_policy(
            names,
            schema_source,
            ProductionPolicy::new(norn_host::STORE_PAGE_SIZE, norn_host::CHANGESET_SIZE)
                .expect("production policy"),
            compose,
        )
    }

    fn serve_with_policy(
        &self,
        names: impl IntoIterator<Item = VaultName>,
        schema_source: Option<SchemaSource>,
        policy: ProductionPolicy,
        compose: impl FnOnce(ProductionEntryOps) -> ProductionEntryOps,
    ) -> ServingHost {
        let root = VaultRoot::new(&self.vault).expect("vault root");
        let entries: Vec<Entry> = names
            .into_iter()
            .map(|name| {
                let mut entry = Entry::new(name, root.clone());
                entry.schema_source = schema_source.clone();
                entry
            })
            .collect();
        register(&self.dirs(), &entries);
        let registry = RegistryRead::from_entries(entries);
        // Taken before the host exists, because the watcher is installed by
        // the attach the host runs and there is no later moment that is still
        // ahead of it.
        let lease = Lease::hold(isolation::REAL_WATCHER, lease_budget());
        // A fixture written just before this can reach FSEvents after the
        // attach reads its history marker, and its late heal would land in a
        // measured window beside the work a case counts. Settled under the
        // lease, since the barrier opens a stream of its own, and from the
        // root above the vault, so its sentinel is no change to the vault.
        // A write the caller makes after this call is not covered.
        if self.settles {
            norn_fs::watch::settle_prior_changes(&self.root, SETTLE_LIMIT)
                .expect("the fixture's writes settle before attachment");
        }
        let ops = compose(ProductionEntryOps::new(self.dirs(), policy));
        // The host takes the ops by value, so the account is taken here or not
        // at all. Reading an account is behind `induced-failure`, so a build
        // without it composes the same host and carries no account.
        #[cfg(feature = "induced-failure")]
        let account = ops.account();
        let host = Host::new(
            registry,
            ops,
            LifecyclePolicy {
                idle_after: IDLE_AFTER,
                worker_slots: norn_host::WORKER_SLOTS,
                watch_poll_interval: norn_host::WATCH_POLL_INTERVAL,
                read_settle_bound: norn_host::READ_SETTLE_BOUND,
                background_threads: norn_host::BACKGROUND_THREADS,
                background_turn_budget: norn_host::BACKGROUND_TURN_BUDGET,
            },
        )
        .expect("production host");
        ServingHost {
            host,
            #[cfg(feature = "induced-failure")]
            account,
            #[cfg(feature = "induced-failure")]
            settled: self.settles,
            _watcher_lease: lease,
        }
    }
}

/// How long a fixture's prior writes may take to pass through FSEvents before
/// a host is built over them.
const SETTLE_LIMIT: Duration = Duration::from_secs(30);

/// The bound on taking the real-watcher lease here.
///
/// The hold window is a whole attachment rather than one wait: the lease is
/// taken before the prior-write barrier and let go when the host drops, and
/// what happens in between is [`SETTLE_LIMIT`] and [`READY_LIMIT`] at its
/// widest. One look at the lock is a syscall, so the probe bound is the
/// syscall's and not the attachment's — the same separation [`state_budget`]
/// draws, over the same two bounds.
fn lease_budget() -> Budget {
    isolation::acquisition_budget(state_budget(SETTLE_LIMIT.saturating_add(READY_LIMIT)))
}

/// A host, and the real-watcher lease that covers the watcher it installs.
///
/// **Every attachment these suites make installs a real platform watcher**,
/// because they attach through [`ProductionEntryOps`]; that watcher is a
/// subscription to the one service the operating system runs for the whole
/// machine, and past some number of live subscriptions the service reports
/// nothing at all to some of them. So the lease and the host are one value: a
/// host cannot be built here without the lease, and the lease cannot be let go
/// while the host that installed the watcher is still serving.
///
/// The lease is not reentrant, so a target that serves through this module
/// takes it here and nowhere else: a caller holds what this hands back and
/// takes none of its own. A target that composes its own host instead of
/// asking for this one takes its own lease around it.
pub struct ServingHost {
    host: Host<ProductionEntryOps>,
    /// What this host's jobs have spent and done. The ops that write it are
    /// inside the host, so the account is taken where the host is built. Every
    /// build writes it and this one reads it, which is what `induced-failure`
    /// gates.
    #[cfg(feature = "induced-failure")]
    account: Arc<JobEvidence>,
    /// Whether this host settled the tree's prior writes before attaching. An
    /// account read from one that did not could count a late fixture heal.
    #[cfg(feature = "induced-failure")]
    settled: bool,
    // Dropped after `host` by declaration order, which is the order that
    // matters: the watcher goes with the host, and the lease covers it.
    _watcher_lease: Lease,
}

#[cfg(feature = "induced-failure")]
impl ServingHost {
    /// What this host's jobs have spent and done, as it stands.
    pub fn evidence(&self) -> EvidenceReading {
        self.counted();
        self.account.read()
    }

    /// The file each counted read of this host's jobs read while a
    /// recording stood ([`norn_host::JobEvidence::files_read`]).
    pub fn files_read(&self) -> Vec<norn_fs::reads::FileRead> {
        self.counted();
        self.account.files_read()
    }

    /// Refuse an account from a host built over an [`Vault::unmeasured`] view.
    fn counted(&self) {
        assert!(
            self.settled,
            "a host built from an unmeasured view cannot count work: \
             build it from a settling view"
        );
    }
}

impl Deref for ServingHost {
    type Target = Host<ProductionEntryOps>;

    fn deref(&self) -> &Self::Target {
        &self.host
    }
}

/// Attach `vault` through `host`, wait for it to become ready, and hand back
/// the demand that got it there.
///
/// **The lease comes back with the attachment rather than being dropped here.**
/// Demand is what an entry's idle reaper counts: an entry with no lease on it is
/// detached once the idle interval passes, and a run that keeps working the
/// host past that interval would lose the attachment underneath itself. Demand
/// is also the only thing that re-attaches an entry that went untrusted, so a
/// caller that means to keep being served holds one.
///
/// A caller that only wants the derived store on disk lets the lease drop: the
/// host it attached through is dropped in the same breath, and that detaches
/// the entry outright.
///
/// An entry that meets a held maintainer lock parks until it is asked again,
/// so this asks again: a child that another case spawns meanwhile holds a copy
/// of a closed host's lock until it execs.
pub fn attach_and_wait(
    host: &Host<ProductionEntryOps>,
    name: &VaultName,
) -> DemandLease<ProductionEntryOps> {
    let mut lease = host.demand(name).expect("request attachment");
    wait_for_ready_and(host, name, READY_LIMIT, |refused| {
        if refused.code() == &ReasonCode::HostMaintainerContended {
            lease = host.retry(name).expect("request attachment again");
        }
    });
    lease
}

/// Wait until the entry under `name` serves the vault, failing past `limit`.
///
/// It asks for nothing: what is waited on is a convergence some demand or
/// some job already set going. Each probe only reads the published state under
/// the entry's gate, so a one-millisecond interval notices convergence promptly
/// without sub-millisecond wakeups competing with parallel test work. The
/// caller's work limit and the state probe bound are unchanged.
pub fn wait_for_ready(host: &Host<ProductionEntryOps>, name: &VaultName, limit: Duration) {
    wait_for_ready_and(host, name, limit, |_| ());
}

/// [`wait_for_ready`], with `met` told each refusal the entry stands on.
fn wait_for_ready_and(
    host: &Host<ProductionEntryOps>,
    name: &VaultName,
    limit: Duration,
    mut met: impl FnMut(&ErrorEnvelope),
) {
    wait_until_with_interval(
        &format!("the entry under `{name}` to serve the vault"),
        state_budget(limit),
        Duration::from_millis(1),
        || match host.state(name) {
            Ok(TrustState::Ready) => Observed::Met(()),
            observed => {
                assert!(
                    !names_no_vault(&observed),
                    "the host serves no vault under `{name}`: {observed:?}"
                );
                if let Err(refused) = &observed {
                    met(refused);
                }
                Observed::pending(format!("the state is {observed:?}"))
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
}

/// What the reload an apply ran once it landed answers about the vault,
/// asked again while it lost its turn: `None` where the vault serves under
/// what landed, and the reload's own refusal otherwise.
///
/// **Watcher work can take the reload's turn.** `init` and `vault migrate`
/// reload once their apply lands, and a reload is refused unless the entry is
/// `Ready` with nothing working over it. A fact the watcher delivers first —
/// the apply's own write seen back, or an edit the case made — leaves the
/// entry warming over the reconcile it owes, and a poll in flight holds the
/// entry's claim; either refuses the reload with nothing of it run. The host
/// does not promise the other order, so a case that pins what the reload
/// itself decides waits for the entry to serve and asks `vault reload` again
/// until the reload runs. Any other refusal is the reload's own answer.
pub fn reload_refusal_once_settled(
    host: &Host<ProductionEntryOps>,
    name: &VaultName,
    refused: Option<ErrorEnvelope>,
) -> Option<ErrorEnvelope> {
    let mut refused = refused;
    // A probe here is not one look at a published state: it waits out the
    // entry's reconcile and runs a reload, so its bound is that work's.
    wait_until(
        &format!("a reload of `{name}` to run rather than lose its turn"),
        reload_budget(READY_LIMIT),
        || {
            if !reload_lost_its_turn(refused.as_ref()) {
                return Observed::Met(refused.take());
            }
            let lost = format!("the reload was refused with {refused:?}");
            wait_for_ready(host, name, READY_LIMIT);
            refused = host
                .vault_reload(&ReloadParams::new(VaultAddress::name(name.clone())))
                .expect("the host answers a reload")
                .err();
            if reload_lost_its_turn(refused.as_ref()) {
                Observed::pending(lost)
            } else {
                Observed::Met(refused.take())
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"))
}

/// Whether `refused` is a reload refusal that says nothing of the reload ran
/// because watcher work held the entry: warming over a reconcile it owes, or
/// busy under a claim.
fn reload_lost_its_turn(refused: Option<&ErrorEnvelope>) -> bool {
    refused.is_some_and(|refused| {
        matches!(
            refused.detail(),
            ErrorDetail::EntryNotReady {
                state: NotReady::Warming { .. },
                ..
            } | ErrorDetail::ReloadBusy { .. }
        )
    })
}

/// Whether what the host answered is the refusal a name it holds no entry under
/// is refused with.
///
/// A wait polls an entry on its way somewhere. A name no entry stands behind is
/// a mistake in the case rather than a state converging, and it converges on
/// nothing, so it ends the wait where it is found instead of at the deadline.
fn names_no_vault(observed: &Result<TrustState, ErrorEnvelope>) -> bool {
    matches!(observed, Err(envelope) if envelope.code() == &ReasonCode::HostUnknownVault)
}

/// The reason an observation says the entry is untrusted for, or nothing where
/// it says something else.
///
/// **The two spellings are one fact.** An untrusted entry does not answer a
/// status read with its state — it refuses the read, under the code that says
/// the derived state cannot be trusted, carrying the reason as the refusal's
/// detail — and which of the two a caller meets depends on where the read came
/// from rather than on what the entry published. Every suite here that reads a
/// withdrawal reads it through this one function, so a case cannot pass by
/// having looked at the spelling the entry did not use.
pub fn untrusted_reason(observed: &Result<TrustState, ErrorEnvelope>) -> Option<UntrustedReason> {
    match observed {
        Ok(TrustState::Untrusted { reason, .. }) => Some(reason.clone()),
        Err(envelope) if envelope.code() == &ReasonCode::HostEntryUntrusted => {
            let ErrorDetail::EntryUntrusted { reason, .. } = envelope.detail() else {
                panic!(
                    "the refusal is coded `host/entry-untrusted` and carries another detail: \
                     {envelope:?}"
                )
            };
            Some(reason.clone())
        }
        _ => None,
    }
}

/// Wait until trust is withdrawn from an entry that is already serving, and
/// hand back the reason it names.
///
/// **`Ready` is where this wait starts rather than a failure.** The condition
/// is met by something the backend reports under live coverage, so the entry
/// serves the vault until the poll that drains the subscription reports it.
/// What says a condition never arrived is `limit` alone, and the failure it
/// raises names the state the entry was last seen in.
///
/// `limit` is the caller's runaway bound rather than a bar on how fast a
/// withdrawal lands: the suites here wait different lengths because their
/// conditions arrive on different schedules, and a bound is not a shared fact.
pub fn wait_for_withdrawn_trust(
    host: &Host<ProductionEntryOps>,
    name: &VaultName,
    limit: Duration,
) -> UntrustedReason {
    wait_until(
        &format!("trust to be withdrawn from the entry under `{name}`"),
        state_budget(limit),
        || {
            let observed = host.state(name);
            match untrusted_reason(&observed) {
                Some(reason) => Observed::Met(reason),
                None => {
                    assert!(
                        !names_no_vault(&observed),
                        "the host serves no vault under `{name}`: {observed:?}"
                    );
                    Observed::pending(format!("the state is {observed:?}"))
                }
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"))
}

/// How long a settle waits between two looks at an entry.
///
/// One look per interval, and the interval is the shared one because what it
/// is sized against is shared: it sits above the watcher poll interval these
/// suites run their hosts at, so consecutive looks fall in different passes of
/// the dispatcher's scan rather than inside one. How *many* looks a case takes
/// is the case's own statement and is passed in.
pub const SETTLE_LOOK: Duration = Duration::from_millis(25);

/// Fail where the entry moves off `published` across `looks` looks, while
/// nothing has addressed the failure it stands on.
///
/// **The look is repeated rather than taken once**, because what a single read
/// cannot separate is an entry standing still from an entry whose re-acquisition
/// has not started yet: putting coverage back takes a job, and a read taken
/// immediately after a withdrawal is taken before that job could run.
///
/// A caller states its own `looks`: a settle that rules out a re-acquisition
/// already on its way is a few dispatch intervals, and a case *about* the
/// stretch an entry holds a cause across is many. Standing still is a claim
/// about states alone, so a case that also needs the ticks to have happened
/// reads them off the host's own account beside this.
#[track_caller]
pub fn assert_stands_across(
    host: &Host<ProductionEntryOps>,
    name: &VaultName,
    published: &UntrustedReason,
    looks: u32,
    subject: &str,
) {
    for _ in 0..looks {
        // Semantic: the passage of time is the subject. This states that the
        // entry did *not* move across a stretch of dispatch intervals, so the
        // stretch is spent rather than waited out — there is no condition whose
        // arrival could end it early.
        std::thread::sleep(SETTLE_LOOK);
        let observed = host.state(name);
        let standing = untrusted_reason(&observed).unwrap_or_else(|| {
            panic!("{subject} moved off the failure nothing addressed: {observed:?}")
        });
        assert_eq!(
            &standing, published,
            "{subject} published a second reason over the first"
        );
    }
}

/// How many documents a store holds, read a bounded page at a time.
///
/// The page is far below the changeset a heal itself holds, so counting what an
/// attachment derived cannot be what a memory reading measures.
pub fn derived_documents(store: &mut Store) -> usize {
    let mut counted = 0;
    for_each_derived_path(store, |_| counted += 1);
    counted
}

/// Every derived path, handed over one at a time, a bounded page behind.
pub fn for_each_derived_path(store: &mut Store, mut visit: impl FnMut(&DocumentPath)) {
    for_each_derived_document(store, |document| visit(&document.path));
}

/// Every derived row, handed over one at a time, a bounded page behind.
///
/// The page loop lives here once because reading a whole vault is the shape
/// every suite in this crate needs and the bound is the point of it: a caller
/// that asked for the vault in one request would be measuring the store's page
/// bound rather than what an attachment derived.
pub fn for_each_derived_document(store: &mut Store, mut visit: impl FnMut(&StoredDocument)) {
    /// How many derived rows are read at a time.
    const PAGE: usize = 64;

    let request = store.begin_request();
    let mut after: Option<DocumentPath> = None;
    loop {
        let page = request
            .stored_documents_after_ordered(after.as_ref(), PAGE, StoredPathOrder::Sensitive)
            .expect("reading a page of derived documents");
        let Some(last) = page.last() else {
            return;
        };
        after = Some(last.path.clone());
        for document in &page {
            visit(document);
        }
    }
}

/// Read content from a fixture that is expected to be readable.
pub fn known<T>(content: &norn_wire::Content<T>) -> &T {
    match content {
        norn_wire::Content::Known { value, .. } => value,
        norn_wire::Content::Unknown { reason, .. } => {
            panic!("expected known fixture content, got unknown ({reason:?})")
        }
        _ => panic!("expected known fixture content, got an unsupported state"),
    }
}
