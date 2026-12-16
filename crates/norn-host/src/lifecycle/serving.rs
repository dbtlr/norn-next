//! The vaults this host serves.
//!
//! One collection answers what the host serves and at which roots. Each entry
//! carries its own registration beside its lifecycle state, so the root a job
//! attaches, the root a recheck classifies, the root a refusal names and the
//! registration a registry request answers with are one fact read from one
//! place — there is no second account of the serving set to disagree with this
//! one about which names exist or where their roots are.
//!
//! # Joining and leaving
//!
//! [`ServingSet::insert`] and [`ServingSet::remove`] are how a vault joins and
//! leaves, and [`ServingSet::replace`] is how an edited registration takes
//! its name's place. Startup takes the first: [`Host::new`] inserts one entry
//! per registration it was built from, so a vault gained later joins the set
//! exactly the way every vault in it joined.
//!
//! Joining while the host runs carries a classification with it, and that is
//! the lifecycle's own move rather than this module's: a set knows which roots
//! it holds, and whether two of them are one root is a filesystem reading taken
//! against the entries a refusal then acts on. The registration verbs —
//! [`Host::vault_register`], [`Host::vault_unregister`] and
//! [`Host::vault_set`] — land on that move, on [`ServingSet::remove`] and on
//! [`ServingSet::replace`], each under the one lock every registration change
//! holds, so no insertion, removal or replacement but startup's runs outside
//! it.
//!
//! [`Host::new`]: crate::Host::new
//! [`Host::vault_register`]: crate::Host::vault_register
//! [`Host::vault_unregister`]: crate::Host::vault_unregister
//! [`Host::vault_set`]: crate::Host::vault_set

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard};

use super::StanceListener;

use norn_config::registry::Entry as Registration;
use norn_fs::Refusal;
use norn_wire::VaultName;

use std::collections::BTreeSet;

use norn_fs::Identity;

use super::background::BackgroundWake;
use super::{Entry, Service, SnapshotSource};
use crate::registry::{Resolution, ResolveRefusal, RootReading, reaching, recheck, resolution};

/// What the caller established about the canonical store name before joining the set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CanonicalStoreObservation {
    Absent,
    NotKnownAbsent,
}

/// Why the serving set stands unchanged.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ServingRefusal {
    /// The set already serves the name. The entry standing there keeps its
    /// registration and its lifecycle state: an insertion that replaced it
    /// would strand whatever that entry holds under a name nothing reaches it
    /// by any more.
    AlreadyServed,
    /// The entry holds something, or something holds the entry. The set
    /// refuses the removal rather than wait or tear down, because a teardown
    /// here would run [`EntryOps::detach`] under the set's own lock and race
    /// every leg standing against the entry.
    ///
    /// **The teardown is the registration change's, before it reaches the
    /// set.** A change that finds an entry held only by its own attachment
    /// takes it out of service in that same gate hold, so no request comes to
    /// hold it again, schedules the idle detach under its own claim, and runs
    /// it on the change's own thread outside both locks, so no other vault's
    /// work queued for the workers holds it up. Where a worker had already
    /// begun the idle detach, the change waits for that one, bounded; past
    /// the bound it puts the entry back in service and refuses. The change
    /// reaches the set only once the entry holds nothing.
    ///
    /// **Work the change neither ends nor outwaits refuses it as it stands.**
    /// The host's own work that ends by itself — a watcher poll, a
    /// maintenance leg, a reconcile turn, or a job leg past its verdict — is
    /// waited out first, bounded, with the entry still in service and its
    /// reads served, because the host polls every attached vault every few
    /// dozen milliseconds and a change refused for meeting one poll is
    /// refused for nothing a caller can see. A request in flight, a job that
    /// does not end by itself — an attach or a from-zero build, a recovery, a
    /// rebuild, a reload or an apply — and work still running at the bound
    /// are refused as they stand, because ending that work is no
    /// registration change's to do. A vault used once is therefore removable
    /// as soon as its own detach ends, without waiting out the idle interval.
    ///
    /// [`EntryOps::detach`]: crate::EntryOps::detach
    Held,
}

/// Every vault this host serves, keyed by the name it is registered under.
///
/// The map is behind a lock because the set is insertable, and every read
/// clones the entry's handle out and lets the lock go: no read holds the set
/// lock across an entry gate, a filesystem read or an [`EntryOps`] call, and
/// the entry a caller holds outlives its removal from the set.
///
/// What a caller keeps from that read differs on the two sides of a dispatch,
/// and both halves carry their own rule. A hold already standing against an
/// entry — a read's handle, a leg's coverage, a lease — ends against that
/// entry rather than against the map it was reached through, so a removal
/// strands nothing that is running. Work in the job channel keeps no handle:
/// it carries a name and an epoch, and the worker that takes it resolves that
/// name through the set again, so a job whose name the set no longer serves
/// reaches no entry and does nothing where it arrives. A job whose name the
/// set serves again reaches the entry serving it now, and does nothing there
/// either: an entry joins at the highest epoch any removed entry stood at, and
/// every job a removed entry left queued carries an epoch below that.
///
/// That second read is what a removal is admitted under while jobs are in
/// flight. A job carrying the entry it was scheduled against would spare the
/// lookup and attach a vault the host has stopped serving, leaving the
/// maintainer lock and the watcher that attach acquired standing under a name
/// nothing reaches to give them back.
///
/// [`ServingSet::remove`] and [`ServingSet::replace`] are the two moves that
/// hold both locks, and each takes them in that order — the set, then the
/// entry's gate. Every other holder of an entry gate reached the entry
/// through a read of the set that has already let go, so no path takes them
/// the other way round.
///
/// The cost of an insertable set over one frozen at construction is one
/// uncontended read lock and one refcount per lookup, and per pass over every
/// entry one allocation plus whatever that pass copies out of the map. Three
/// passes exist. [`ServingSet::snapshot`] copies the handles — N refcount
/// increments taking the reading and N decrements dropping it — and a
/// dispatcher tick takes three such readings. [`ServingSet::recheck`] copies
/// the name and root of every entry instead: two allocations each and no
/// refcount, and it stats every one of those roots. It runs on the legs that
/// acquire coverage and on the signals that invalidate it, never on a request
/// path. [`ServingSet::registrations`] copies every entry's whole
/// registration and reads nothing else, and a listing answers from it;
/// [`ServingSet::containing`] is that pass followed by a stat of every root it
/// copied, which makes it the one request path that stats the served roots,
/// and it is counted as a classification for that. That is the price of
/// insertability: a pass over a set nothing can join borrows its entries in
/// place and pays neither. A scan reads the set once and works from that
/// reading, so a vault that joins mid-scan is served from the next pass.
///
/// [`EntryOps`]: crate::EntryOps
pub(crate) struct ServingSet<A: SnapshotSource> {
    entries: RwLock<BTreeMap<VaultName, Arc<Entry<A>>>>,
    /// How many classifications this set has run. Each one stats every served
    /// root, so this counts the set's whole filesystem cost, and a path that
    /// leaves it unmoved spent no stat on the registry.
    classifications: AtomicUsize,
    /// The highest epoch any entry this set removed or replaced stood at,
    /// which is where an entry joining it starts.
    ///
    /// A job is queued at the epoch its entry stood at, and the entry moves
    /// past it before the job's queue slot is given up — so a removed or
    /// replaced entry, which holds no slot, stands past every job it left
    /// queued. Written and read under the set's write lock.
    retired_epoch: AtomicU64,
    /// The host's background scheduler, which every entry this set serves
    /// sends its wakes to.
    wake: BackgroundWake,
    /// Optional host-level listener signalled with the vault name whenever an
    /// entry changes stance, used by `norn-serve` to wake matching warming
    /// retries without triggering retries for unrelated vaults.
    stance_listener: Arc<Mutex<Option<StanceListener>>>,
}

impl<A: SnapshotSource> ServingSet<A> {
    /// A set serving nothing, whose entries wake `wake`.
    pub(crate) fn new(wake: BackgroundWake) -> Self {
        Self {
            entries: RwLock::new(BTreeMap::new()),
            classifications: AtomicUsize::new(0),
            retired_epoch: AtomicU64::new(0),
            wake,
            stance_listener: Arc::new(Mutex::new(None)),
        }
    }

    /// Install a host-level listener notified with the vault name whenever any
    /// entry changes stance.
    pub(crate) fn set_stance_listener(&self, listener: StanceListener) {
        *self
            .stance_listener
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(listener);
    }

    /// How many passes that stat every served root have run against this set.
    ///
    /// A caller reads this to hold a path to the root stats it spends: the
    /// counter moves once per [`ServingSet::recheck`] and once per
    /// [`ServingSet::containing`], and each of those stats every served root.
    /// It counts those stats alone, not the other reads a pass takes.
    ///
    /// The set is this crate's own, so a bar outside it reads this through
    /// `Host::classifications`, which is the narrowest surface that reaches it.
    /// Both stand on the same terms: the count is written by every pass that
    /// stats the roots and read by the cases and suites that assert what an
    /// act stated, so the reader is compiled for this crate's own cases and
    /// for the harness-reachable feature and for nothing else.
    #[cfg(any(feature = "induced-failure", test))]
    pub(crate) fn classifications(&self) -> usize {
        self.classifications.load(Ordering::SeqCst)
    }

    /// The entry serving `name`, and nothing where the set serves no such name.
    pub(crate) fn get(&self, name: &VaultName) -> Option<Arc<Entry<A>>> {
        crate::request_tally::visit_entries(1);
        self.entries
            .read()
            .expect("serving set poisoned")
            .get(name)
            .cloned()
    }

    /// The entry serving `name`, as [`ServingSet::get`] answers it, for a
    /// caller inside a drop, read through a poisoned set as
    /// [`ServingSet::read_in_a_drop`] reads it.
    pub(crate) fn get_in_a_drop(&self, name: &VaultName) -> Option<Arc<Entry<A>>> {
        self.read_in_a_drop().get(name).cloned()
    }

    /// Every entry the set serves, ascending by name, as
    /// [`ServingSet::snapshot`] answers it, for the host's destruction, read
    /// through a poisoned set as [`ServingSet::read_in_a_drop`] reads it.
    pub(crate) fn snapshot_in_a_drop(&self) -> Vec<Arc<Entry<A>>> {
        self.read_in_a_drop().values().cloned().collect()
    }

    /// The set's map for a reader inside a drop. Every drop-side read of the
    /// set comes through here.
    ///
    /// **It reads through a poisoned set on every thread**, unwinding or not,
    /// for the reason every drop-side take of an entry gate does: a panic here
    /// aborts an unwinding thread, and on any other thread it stops partway a
    /// drop that gives resources back. Reading through is safe because the
    /// writers of the set that can panic under its write lock — a removal or a
    /// replacement meeting a poisoned entry gate — panic before they change
    /// the map, so a poisoned set's map is whole.
    fn read_in_a_drop(&self) -> RwLockReadGuard<'_, BTreeMap<VaultName, Arc<Entry<A>>>> {
        self.entries.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Clear a poisoned set, for a case that poisoned it on purpose.
    #[cfg(test)]
    pub(crate) fn clear_poison(&self) {
        self.entries.clear_poison();
    }

    /// Every entry the set serves at this instant, ascending by name.
    pub(crate) fn snapshot(&self) -> Vec<Arc<Entry<A>>> {
        let entries: Vec<_> = self
            .entries
            .read()
            .expect("serving set poisoned")
            .values()
            .cloned()
            .collect();
        crate::request_tally::visit_entries(entries.len());
        entries
    }

    /// Every registration the set serves at this instant, ascending by name.
    ///
    /// The registrations are copied out under the read guard and the guard
    /// goes back before this returns, so what a caller then does with them —
    /// a filesystem read included — stands outside the set's lock and holds
    /// no entry alive.
    pub(crate) fn registrations(&self) -> Vec<Registration> {
        let registrations: Vec<_> = self
            .entries
            .read()
            .expect("serving set poisoned")
            .values()
            .map(|entry| entry.registration.clone())
            .collect();
        crate::request_tally::visit_registrations(registrations.len());
        registrations
    }

    /// The registration whose root most specifically contains `directory`,
    /// judged by [`containing`](crate::registry::containing) against every
    /// registration the set serves at this instant, or the name suggested for
    /// it where none does: the [`resolution`] of the one snapshot.
    ///
    /// The registrations are copied out through [`ServingSet::registrations`]
    /// and keyed by the name the set keys them by, so the stats the judgement
    /// takes stand outside the set's lock. Those stats reach every served
    /// root, which is a classification's cost, so the pass is counted as one.
    pub(crate) fn containing(&self, directory: &Path) -> Result<Resolution, ResolveRefusal> {
        let registrations = self
            .registrations()
            .into_iter()
            .map(|registration| (registration.name.clone(), registration))
            .collect();
        self.classifications.fetch_add(1, Ordering::SeqCst);
        resolution(&registrations, directory)
    }

    /// Every name the set serves at this instant, ascending: the account of
    /// taken names a suggestion is judged against. The names are copied out
    /// under the read guard, which goes back before this returns.
    pub(crate) fn names(&self) -> Vec<VaultName> {
        let names: Vec<_> = self
            .entries
            .read()
            .expect("serving set poisoned")
            .keys()
            .cloned()
            .collect();
        crate::request_tally::visit_registrations(names.len());
        names
    }

    /// Classify `name`'s root against every other root the set serves.
    ///
    /// The reading is taken over the set as it stands, so a vault that joined
    /// after startup is classified like every other one: an alias of an
    /// established root cannot enter unseen, and the name it duplicates learns
    /// of it at the next read of its own root.
    ///
    /// A name the set does not serve has no root to read, and classifying the
    /// rest on its behalf would only spend filesystem reads on an answer that
    /// is about no entry. The map itself is what answers that membership, under
    /// the read guard the roots are cloned out of: an unserved name costs one
    /// keyed lookup rather than a pass over a snapshot.
    ///
    /// The guard goes back before the classification runs, so the filesystem
    /// reads below stand outside the set's lock like every other read here.
    /// What comes out under it is the name and root the classification reads
    /// and nothing else: a pass carrying entry handles instead would hold every
    /// entry in the set alive across the filesystem reads, and a removal
    /// concurrent with one would drop its entry here rather than at the
    /// removal.
    pub(crate) fn recheck(&self, name: &VaultName) -> Result<RootReading, Refusal> {
        let roots = {
            let entries = self.entries.read().expect("serving set poisoned");
            if !entries.contains_key(name) {
                return Ok(RootReading::default());
            }
            entries
                .values()
                .map(|entry| {
                    (
                        entry.registration.name.clone(),
                        entry.registration.root.clone(),
                    )
                })
                .collect::<Vec<_>>()
        };
        crate::request_tally::visit_registrations(roots.len());
        self.classifications.fetch_add(1, Ordering::SeqCst);
        recheck(
            roots.iter().map(|(name, root)| (name, root.as_path())),
            name,
        )
    }

    /// Every name the set serves whose root reaches `identity` at this
    /// instant.
    ///
    /// The name and root of every entry are copied out under the read guard,
    /// and the stats run after it goes back, as [`ServingSet::recheck`]'s do.
    /// They reach every served root, so the pass is counted as a
    /// classification.
    pub(crate) fn reaching(&self, identity: Identity) -> BTreeSet<VaultName> {
        let roots = self
            .entries
            .read()
            .expect("serving set poisoned")
            .values()
            .map(|entry| {
                (
                    entry.registration.name.clone(),
                    entry.registration.root.clone(),
                )
            })
            .collect::<Vec<_>>();
        self.classifications.fetch_add(1, Ordering::SeqCst);
        reaching(
            roots.iter().map(|(name, root)| (name, root.as_path())),
            identity,
        )
    }

    /// Serve one more vault, from now.
    ///
    /// The entry appears exactly as an entry read at startup does — Unattached,
    /// holding nothing, demandable, its claim at the highest epoch a removed
    /// entry stood at — so the demand that follows attaches it the
    /// way it attaches any registered vault, classification and maintainer
    /// singleton included. What a join into a *running* host owes beyond that
    /// is the classification of the incumbents, which is the lifecycle's move
    /// around this one.
    pub(crate) fn insert(
        &self,
        registration: Registration,
        storage: CanonicalStoreObservation,
    ) -> Result<(), ServingRefusal> {
        let mut entries = self.entries.write().expect("serving set poisoned");
        if entries.contains_key(&registration.name) {
            return Err(ServingRefusal::AlreadyServed);
        }
        entries.insert(
            registration.name.clone(),
            Arc::new(Entry::unattached(
                registration,
                self.retired_epoch.load(Ordering::SeqCst),
                storage,
                self.wake.clone(),
                Arc::clone(&self.stance_listener),
            )),
        );
        Ok(())
    }

    /// Stop serving `name`, where the entry serving it holds nothing and
    /// nothing holds it.
    ///
    /// The predicate is read under the entry's own gate and under the set's
    /// write lock together, so an entry that becomes held between the two is
    /// not one this removes: a demand reaches the entry through the set, and
    /// the set is not readable while this decides.
    ///
    /// **An entry an unregistration has already withdrawn is removed as it
    /// stands.** The withdrawal found nothing but the entry's own attachment
    /// holding it, kept every door off the entry from then on, and waited
    /// until the detach it began left the entry holding nothing, so its
    /// answer is the one that binds and this refuses nothing.
    ///
    /// **The entry is retired under that same gate hold.** A caller that read
    /// the entry out of the set before this took it out still holds it, and
    /// every door such a caller asks through reads the entry's service first
    /// — so what it is answered is the name being unknown, never work
    /// scheduled against an entry the set no longer serves.
    ///
    /// A name the set does not serve is already not served, and removing it
    /// changes nothing. Whether the name was served is the caller's to ask
    /// first where it answers differently for the two.
    ///
    /// The entry the set gives up is dropped after the write lock goes back.
    /// The last handle to an entry runs its state's drop glue — the reader the
    /// caller's coverage minted among it — which is work no holder of this
    /// lock does.
    pub(crate) fn remove(&self, name: &VaultName) -> Result<(), ServingRefusal> {
        let mut entries = self.entries.write().expect("serving set poisoned");
        let Some(entry) = entries.get(name) else {
            return Ok(());
        };
        {
            let mut state = entry.gate.lock().expect("entry gate poisoned");
            if state.service == Service::Served && state.held_by_anything() {
                return Err(ServingRefusal::Held);
            }
            state.service = Service::Retired;
            self.retired_epoch
                .fetch_max(state.claim.epoch(), Ordering::SeqCst);
        }
        let removed = entries.remove(name);
        drop(entries);
        drop(removed);
        Ok(())
    }

    /// Serve `registration` from now under its name, in place of the entry
    /// serving that name, where that entry holds nothing and nothing holds
    /// it.
    ///
    /// The predicate is [`ServingSet::remove`]'s, read the same way, and an
    /// entry a registration change has already withdrawn is replaced as it
    /// stands. **The replaced entry stays withdrawn**: a caller that read it
    /// out of the set before this took it out is answered as held, and
    /// reaches the new entry by asking again. The new entry joins as
    /// [`ServingSet::insert`] joins one, at the highest epoch a removed or
    /// replaced entry stood at — this one's included — so no job the
    /// replaced entry left queued reaches it.
    ///
    /// A name the set does not serve has nothing to replace, and the entry
    /// joins as a new one.
    pub(crate) fn replace(
        &self,
        registration: Registration,
        storage: CanonicalStoreObservation,
    ) -> Result<(), ServingRefusal> {
        let mut entries = self.entries.write().expect("serving set poisoned");
        if let Some(entry) = entries.get(&registration.name) {
            let mut state = entry.gate.lock().expect("entry gate poisoned");
            if state.service == Service::Served && state.held_by_anything() {
                return Err(ServingRefusal::Held);
            }
            state.service = Service::Withdrawn;
            self.retired_epoch
                .fetch_max(state.claim.epoch(), Ordering::SeqCst);
        }
        let replaced = entries.insert(
            registration.name.clone(),
            Arc::new(Entry::unattached(
                registration,
                self.retired_epoch.load(Ordering::SeqCst),
                storage,
                self.wake.clone(),
                Arc::clone(&self.stance_listener),
            )),
        );
        drop(entries);
        drop(replaced);
        Ok(())
    }
}
