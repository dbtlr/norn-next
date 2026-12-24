//! Immutable, admitted tuple relations. Source aggregation stays in the count composer.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use norn_db::rusqlite::{self, Row, params_from_iter, types::Value};
use norn_db::{TemporaryDatabase, TemporaryFile};
use norn_wire::{
    AnswerAdvisory, CountParams, Cursor, CursorKey, GroupEntry, Moved, PagedRows,
    Snapshot as Reading, Tally, Unsatisfied, fold_tag,
};

use super::statement::{entry_value, read_entry};
use super::{CountStatement, CountWork, Counted, Member, Tallies, compose_tallies};
use crate::fields::{ContentModel, TypedOrder};
use crate::read::{
    Conjunction, FieldOrder, KeysetPage, Lookups, PageRefusal, Ran, Stepped, StreamFailure,
};
use crate::store::Snapshot;

/// Retention limits for a store's immutable grouped results. Source query
/// sorter spill files are outside this retained-table quota. Lifetime bounds
/// usability; expired storage is reclaimed by the next multi-key count or
/// when the store and its readers close.
#[derive(Clone, Copy, Debug)]
pub struct CountRetentionPolicy {
    pub lifetime: Duration,
    pub max_results: usize,
    pub max_result_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
}

impl Default for CountRetentionPolicy {
    fn default() -> Self {
        Self {
            lifetime: Duration::from_secs(600),
            max_results: 32,
            max_result_bytes: None,
            total_bytes: None,
        }
    }
}

/// Statements executed on disposable result storage, never on lane-1.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CountResultStatement {
    Configure,
    Create,
    Begin,
    Insert,
    Commit,
    Page,
    Size,
    Identity,
}
pub const COUNT_RESULT_STATEMENTS: usize = 8;
impl CountResultStatement {
    pub const fn all() -> [Self; COUNT_RESULT_STATEMENTS] {
        [
            Self::Configure,
            Self::Create,
            Self::Begin,
            Self::Insert,
            Self::Commit,
            Self::Page,
            Self::Size,
            Self::Identity,
        ]
    }
    pub const fn slot(self) -> usize {
        match self {
            Self::Configure => 0,
            Self::Create => 1,
            Self::Begin => 2,
            Self::Insert => 3,
            Self::Commit => 4,
            Self::Page => 5,
            Self::Size => 6,
            Self::Identity => 7,
        }
    }
}

#[derive(Clone)]
pub(super) struct CountOrigin {
    pub snapshot: Reading,
    pub unsatisfied: Vec<Unsatisfied>,
    pub advisories: Vec<AnswerAdvisory>,
}

pub(super) struct CountSource<'a, 'm> {
    pub members: &'a [Member<'m>],
    pub conjunction: &'a Conjunction,
    pub declared: &'a ContentModel,
}

pub(super) struct RetainPage<'a> {
    pub params: &'a CountParams,
    pub origin: CountOrigin,
    pub limit: usize,
    pub after: Option<&'a [GroupEntry]>,
    pub time: CountTime,
}

pub(super) struct TallyPage {
    pub rows: Vec<Tally>,
    pub next: Option<Tally>,
    pub result_id: Option<String>,
}

pub(crate) struct CountResults {
    directory: Option<std::path::PathBuf>,
    state: Mutex<Registry>,
    policy: CountRetentionPolicy,
}
#[derive(Default)]
struct Registry {
    populations: BTreeMap<String, Arc<Population>>,
    entries: BTreeMap<String, Arc<Retained>>,
    occupied: u64,
    slots: usize,
}

#[derive(Clone)]
enum Populated {
    Retained(Arc<Retained>),
    /// Complete multi-key result that fit within a single page without
    /// creating a disposable `TemporaryDatabase`.
    Inline(Arc<Vec<(Vec<u8>, Tally)>>),
}

#[derive(Default)]
struct Population {
    value: Mutex<Option<Result<Populated, PageRefusal>>>,
    changed: Condvar,
}
impl Population {
    fn wait(&self, deadline: Instant) -> Result<Populated, PageRefusal> {
        let mut value = self
            .value
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(value) = &*value {
                return value.clone();
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(PageRefusal::CountResultBusy);
            }
            value = self
                .changed
                .wait_timeout(value, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }
}
/// Unwind releases the build claim and wakes followers as well as ordinary errors.
struct PopulationClaim {
    owner: Arc<CountResults>,
    key: String,
    population: Arc<Population>,
}
impl Drop for PopulationClaim {
    fn drop(&mut self) {
        {
            let mut value = self
                .population
                .value
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if value.is_none() {
                *value = Some(Err(failed(
                    "the result population ended before publication",
                )));
            }
        }
        self.population.changed.notify_all();
        let mut state = self
            .owner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state
            .populations
            .get(&self.key)
            .is_some_and(|population| Arc::ptr_eq(population, &self.population))
        {
            state.populations.remove(&self.key);
        }
    }
}
impl Default for CountResults {
    fn default() -> Self {
        Self::new(CountRetentionPolicy::default())
    }
}
impl std::fmt::Debug for CountResults {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CountResults").finish_non_exhaustive()
    }
}
impl Drop for CountResults {
    fn drop(&mut self) {
        for result in self
            .state
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .values()
        {
            result.retire();
        }
    }
}
impl CountResults {
    pub(crate) fn new(policy: CountRetentionPolicy) -> Self {
        Self {
            directory: None,
            state: Mutex::new(Registry::default()),
            policy,
        }
    }
    pub(crate) fn for_store(policy: CountRetentionPolicy, path: &std::path::Path) -> Self {
        let mut results = Self::new(policy);
        results.directory = Some(path.with_extension("count-results"));
        results
    }
    pub(crate) fn sweep(&self) -> Result<usize, crate::StoreError> {
        match &self.directory {
            Some(directory) => norn_db::sweep_temporary_directory(directory).map_err(Into::into),
            None => Ok(0),
        }
    }
    pub(crate) fn policy(&self) -> CountRetentionPolicy {
        self.policy
    }
    fn lock(&self) -> Result<MutexGuard<'_, Registry>, PageRefusal> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }
    fn prune(&self, now: Instant) -> Result<(), PageRefusal> {
        let retired = {
            let mut state = self.lock()?;
            let expired = state
                .entries
                .iter()
                .filter(|(_, entry)| {
                    now >= entry.deadline || !entry.healthy.load(Ordering::Acquire)
                })
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>();
            expired
                .into_iter()
                .filter_map(|id| state.entries.remove(&id))
                .collect::<Vec<_>>()
        };
        // Closing disposable files can perform I/O; never do it under the registry lock.
        for result in &retired {
            result.retire();
        }
        drop(retired);
        Ok(())
    }
    fn reserve(self: &Arc<Self>, time: CountTime) -> Result<Reservation, PageRefusal> {
        let mut state = self.lock()?;
        let remaining = self
            .policy
            .total_bytes
            .map(|total| total.saturating_sub(state.occupied));
        let limit = match (self.policy.max_result_bytes, remaining) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let capacity = || PageRefusal::CountResultCapacity {
            retry_after_millis: state
                .entries
                .values()
                .map(|entry| {
                    u64::try_from(
                        entry
                            .deadline
                            .saturating_duration_since(time.now())
                            .as_millis(),
                    )
                    .unwrap_or(u64::MAX)
                })
                .min(),
        };
        let maximum = match (self.policy.max_result_bytes, self.policy.total_bytes) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        if state.slots >= self.policy.max_results {
            return Err(capacity());
        }
        let on_full = limit.map(|bytes| {
            if Some(bytes) == maximum {
                PageRefusal::CountResultTooLarge { max_bytes: bytes }
            } else {
                capacity()
            }
        });
        if limit.is_some_and(|bytes| bytes < 8192) {
            return Err(on_full.expect("quota"));
        }
        let bytes = limit.unwrap_or(0);
        state.occupied = state.occupied.checked_add(bytes).ok_or_else(capacity)?;
        state.slots += 1;
        Ok(Reservation {
            owner: Arc::clone(self),
            bytes,
            limit,
            active: true,
        })
    }
}

struct Reservation {
    owner: Arc<CountResults>,
    bytes: u64,
    limit: Option<u64>,
    active: bool,
}
impl Reservation {
    fn commit(
        mut self,
        built: BuiltResult,
        request: CountParams,
        origin: CountOrigin,
        orders: Vec<Order>,
        schema: Option<String>,
        deadline: Instant,
    ) -> Arc<Retained> {
        {
            let mut state = self
                .owner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.occupied = state.occupied - self.bytes + built.bytes;
        }
        self.active = false;
        let file = built.database.shared_file();
        drop(built.database);
        Arc::new(Retained {
            id: built.id,
            digest: selection_digest(&request),
            request,
            origin,
            orders,
            source_schema: schema,
            deadline,
            bytes: built.bytes,
            healthy: AtomicBool::new(true),
            file,
            pools: Mutex::new(Vec::new()),
            owner: Arc::downgrade(&self.owner),
        })
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        if self.active {
            let mut state = self
                .owner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.occupied -= self.bytes;
            state.slots -= 1;
        }
    }
}
struct BuiltResult {
    database: TemporaryDatabase,
    bytes: u64,
    id: String,
}

enum PopulatedBuild {
    Retained(Box<BuiltResult>),
    Inline(Vec<(Vec<u8>, Tally)>),
}
struct Retained {
    id: String,
    digest: String,
    request: CountParams,
    origin: CountOrigin,
    orders: Vec<Order>,
    source_schema: Option<String>,
    deadline: Instant,
    bytes: u64,
    healthy: AtomicBool,
    file: Option<Arc<TemporaryFile>>,
    pools: Mutex<Vec<crate::read_budget::Pool>>,
    owner: Weak<CountResults>,
}
impl Drop for Retained {
    fn drop(&mut self) {
        self.retire();
        drop(self.file.take());
        if let Some(owner) = self.owner.upgrade() {
            let mut state = owner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.occupied -= self.bytes;
            state.slots -= 1;
        }
    }
}

/// How one member of a grouping reads a label back as its group's sort key:
/// the label itself, its typed sort key, or a tag's fold.
pub(super) enum Order {
    Raw,
    Typed(TypedOrder),
    Tag,
}
impl Order {
    pub(super) fn of(member: &Member<'_>, declared: &ContentModel) -> Self {
        match member.shape {
            super::GroupMember::Field(FieldOrder::Raw) => Self::Raw,
            super::GroupMember::Field(FieldOrder::Typed) => Self::Typed(
                declared
                    .typed_order(member.key.expect("field key"))
                    .expect("typed order")
                    .clone(),
            ),
            super::GroupMember::Tag => Self::Tag,
        }
    }
    fn read(&self, label: &str) -> Option<String> {
        match self {
            Self::Raw => Some(label.to_string()),
            Self::Typed(order) => order.sort_key(label),
            Self::Tag => Some(fold_tag(label)),
        }
    }
    /// Where a group labelled `entry` stands under this order: a special
    /// group as it is, and a value as its label's sort key. `None` is an entry
    /// no group of this order is labelled by: a label the typed order does not
    /// read, or a tag with no usable value.
    pub(super) fn place(&self, entry: &GroupEntry) -> Option<GroupEntry> {
        match entry {
            GroupEntry::Missing {} => Some(GroupEntry::missing()),
            GroupEntry::NoUsableValue {} => {
                (!matches!(self, Self::Tag)).then(GroupEntry::no_usable_value)
            }
            GroupEntry::Value { value, .. } => self.read(value).map(GroupEntry::value),
            _ => None,
        }
    }
}

/// Injected request time advances by real elapsed work within the call.
#[derive(Clone, Copy)]
pub(super) struct CountTime {
    at: Instant,
    started: Instant,
}
impl CountTime {
    pub fn new(at: Instant) -> Self {
        Self {
            at,
            started: Instant::now(),
        }
    }
    fn now(self) -> Instant {
        self.at + self.started.elapsed()
    }
}

/// A tuple of placed entries ([`Order::place`]) as bytes in the tuple's own
/// order: a special group is its byte, and a value a greater one, then its
/// sort key, terminated so that a prefix orders first.
fn tuple_key<'a>(members: impl IntoIterator<Item = &'a GroupEntry>) -> Vec<u8> {
    let mut encoded = Vec::new();
    for member in members {
        match member.as_value() {
            None => encoded.push(u8::from(matches!(member, GroupEntry::NoUsableValue {}))),
            Some(text) => {
                encoded.push(2);
                for byte in text.bytes() {
                    if byte == 0 {
                        encoded.extend_from_slice(&[0, 255]);
                    } else {
                        encoded.push(byte);
                    }
                }
                encoded.extend_from_slice(&[0, 0]);
            }
        }
    }
    encoded
}
pub(super) fn selection_digest(params: &CountParams) -> String {
    let selection = serde_json::to_string(&(&params.vault, &params.by, &params.predicates))
        .expect("typed count selection serializes");
    crate::hash::sub_fingerprint(&selection)
}
fn binding(params: &CountParams) -> CountParams {
    let mut copy = params.clone();
    copy.after = None;
    copy.limit = None;
    copy
}
fn failed(problem: impl std::fmt::Display) -> PageRefusal {
    PageRefusal::CountResultFailed {
        message: problem.to_string(),
    }
}
fn scratch_error(problem: rusqlite::Error) -> PageRefusal {
    // A dirty temporary pager can exhaust storage on COMMIT as well as INSERT.
    // SQLite gives page quotas and filesystem exhaustion the same FULL code.
    if problem.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull) {
        PageRefusal::CountResultStorageFull
    } else {
        failed(norn_db::sql("using disposable count results", problem))
    }
}
fn record_run(
    db: &TemporaryDatabase,
    name: CountResultStatement,
    sql: String,
    values: Vec<Value>,
    capture: bool,
) -> Result<Ran, PageRefusal> {
    let mut ran = Ran::new(crate::read::ReadStatement::CountResult(name), (sql, values));
    if capture {
        ran.external_plan = Some(
            db.emitted_plan(ran.sql(), params_from_iter(ran.values().iter()))
                .map_err(failed)?,
        );
    }
    Ok(ran)
}
fn result_rows<T>(
    db: &TemporaryDatabase,
    name: CountResultStatement,
    sql: String,
    values: Vec<Value>,
    lookups: &mut Lookups,
    work: &mut CountWork,
    read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, PageRefusal> {
    result_rows_checked(db, name, sql, values, lookups, work, read, None)
}

#[allow(clippy::too_many_arguments)] // A page's health verdict belongs beside its driver error.
fn result_rows_checked<T>(
    db: &TemporaryDatabase,
    name: CountResultStatement,
    sql: String,
    values: Vec<Value>,
    lookups: &mut Lookups,
    work: &mut CountWork,
    read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    health: Option<&AtomicBool>,
) -> Result<Vec<T>, PageRefusal> {
    let failure = |error: rusqlite::Error| {
        use rusqlite::ErrorCode;
        let transient = matches!(
            error.sqlite_error_code(),
            Some(
                ErrorCode::DatabaseBusy
                    | ErrorCode::DatabaseLocked
                    | ErrorCode::OutOfMemory
                    | ErrorCode::SystemIoFailure
                    | ErrorCode::CannotOpen
                    | ErrorCode::DiskFull
                    | ErrorCode::OperationInterrupted
                    | ErrorCode::PermissionDenied
                    | ErrorCode::ReadOnly
            )
        );
        if !transient && let Some(health) = health {
            health.store(false, Ordering::Release);
        }
        scratch_error(error)
    };
    let mut ran = record_run(db, name, sql, values, lookups.capture_results)?;
    #[cfg(feature = "induced-failure")]
    if name == CountResultStatement::Page
        && let Some(error) = crate::faults::result_page_failure()
    {
        return Err(failure(error));
    }
    crate::counters::count_prepare_cached();
    let mut statement = db
        .connection()
        .prepare_cached(ran.sql())
        .map_err(&failure)?;
    Stepped::reset(&statement);
    let rows = statement
        .query_map(params_from_iter(ran.values().iter()), read)
        .map_err(&failure)?
        .collect::<rusqlite::Result<Vec<T>>>();
    ran.stepped = Stepped::of(&statement);
    work.statements += 1;
    work.stepped(ran.stepped);
    lookups.ran.push(ran);
    rows.map_err(failure)
}
fn control_into(
    db: &TemporaryDatabase,
    name: CountResultStatement,
    sql: &str,
    capture_results: bool,
    ran_out: &mut Vec<Ran>,
    work: &mut CountWork,
) -> Result<(), PageRefusal> {
    let mut ran = record_run(db, name, sql.to_string(), Vec::new(), capture_results)?;
    crate::counters::count_prepare_cached();
    let mut statement = db
        .connection()
        .prepare_cached(ran.sql())
        .map_err(scratch_error)?;
    Stepped::reset(&statement);
    let rows = statement
        .query_map(params_from_iter(ran.values().iter()), |_| Ok(()))
        .map_err(scratch_error)?
        .collect::<rusqlite::Result<Vec<()>>>();
    ran.stepped = Stepped::of(&statement);
    work.statements += 1;
    work.stepped(ran.stepped);
    ran_out.push(ran);
    rows.map_err(scratch_error)?;
    Ok(())
}
fn control(
    db: &TemporaryDatabase,
    name: CountResultStatement,
    sql: &str,
    lookups: &mut Lookups,
    work: &mut CountWork,
) -> Result<(), PageRefusal> {
    control_into(
        db,
        name,
        sql,
        lookups.capture_results,
        &mut lookups.ran,
        work,
    )
}

impl Snapshot {
    /// A retained result is looked up before compiling against a newer schema.
    /// A changed request returns None and follows ordinary tuple-position
    /// judgment, which refuses a changed grouping.
    pub(super) fn resume_retained_count(
        &self,
        params: &CountParams,
        limit: usize,
        lookups: &mut Lookups,
        time: CountTime,
    ) -> Result<Option<Counted>, PageRefusal> {
        let Some(cursor) = &params.after else {
            return Ok(None);
        };
        let Some(id) = cursor.retained_count_id() else {
            return Ok(None);
        };
        if cursor.retained_count_binding() != Some(selection_digest(params).as_str()) {
            return Ok(None);
        }
        let owner = self.count_results();
        owner.prune(time.now())?;
        let retained = owner
            .lock()?
            .entries
            .get(id)
            .cloned()
            .ok_or(PageRefusal::CountCursorExpired)?;
        if retained.request != binding(params) {
            return Ok(None);
        }
        if cursor.snapshot() != &retained.origin.snapshot {
            return Err(PageRefusal::cursor_not_taken(cursor, PagedRows::Tally));
        }
        let CursorKey::Tally { group, .. } = cursor.key() else {
            return Err(PageRefusal::cursor_not_taken(cursor, PagedRows::Tally));
        };
        if group.len() != retained.orders.len() {
            return Err(PageRefusal::cursor_not_taken(cursor, PagedRows::Tally));
        }
        let normalized = group
            .iter()
            .zip(&retained.orders)
            .map(|(entry, order)| {
                order
                    .place(entry)
                    .ok_or_else(|| PageRefusal::cursor_not_taken(cursor, PagedRows::Tally))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut work = CountWork::default();
        let page = self.result_page(
            &retained,
            limit,
            Some(&normalized),
            lookups,
            &mut work,
            time,
        )?;
        Ok(Some(retained.answer(page, Vec::new(), work)))
    }

    pub(super) fn retained_tallies(
        &self,
        request: RetainPage<'_>,
        source: CountSource<'_, '_>,
        lookups: &mut Lookups,
        work: &mut CountWork,
    ) -> Result<TallyPage, PageRefusal> {
        let RetainPage {
            params,
            origin,
            limit,
            after,
            time,
        } = request;
        let CountSource {
            members,
            conjunction,
            declared,
        } = source;
        let owner = self.count_results();
        owner.prune(time.now())?;
        if conjunction.matches_nothing {
            return Ok(TallyPage {
                rows: Vec::new(),
                next: None,
                result_id: None,
            });
        }
        if self
            .grant
            .borrow()
            .as_ref()
            .is_some_and(|grant| grant.scratch.is_none())
        {
            return Err(PageRefusal::CountResultCapacity {
                retry_after_millis: None,
            });
        }
        let request = binding(params);
        let schema = declared.schema().map(str::to_string);
        let key = serde_json::to_string(&(&request, &origin.snapshot, &schema))
            .expect("typed count identity serializes");
        let mut force_retain = false;
        let mut _claim: Option<PopulationClaim> = None;
        let retained = loop {
            _claim = None;
            // Retries forced to retain share their own population key so
            // concurrent smaller-page callers deduplicate without re-joining
            // an inline-capable leader's population.
            let pop_key = if force_retain {
                format!("retained:{key}")
            } else {
                key.clone()
            };
            let (reused, population, leader) = {
                let mut state = owner.lock()?;
                let reused = state
                    .entries
                    .values()
                    .find(|entry| {
                        entry.request == request
                            && entry.origin.snapshot == origin.snapshot
                            && entry.source_schema == schema
                            && time.now() + owner.policy.lifetime / 2 <= entry.deadline
                    })
                    .cloned();
                if reused.is_some() {
                    (reused, None, false)
                } else if let Some(population) = state.populations.get(&pop_key) {
                    (None, Some(Arc::clone(population)), false)
                } else {
                    let population = Arc::new(Population::default());
                    state
                        .populations
                        .insert(pop_key.clone(), Arc::clone(&population));
                    (None, Some(population), true)
                }
            };
            _claim = leader.then(|| PopulationClaim {
                owner: Arc::clone(owner),
                key: pop_key.clone(),
                population: Arc::clone(population.as_ref().expect("leader population")),
            });
            let populated = match reused {
                Some(retained) => Populated::Retained(retained),
                None if leader => {
                    #[cfg(feature = "induced-failure")]
                    crate::faults::before_result_population();
                    let inline_limit =
                        (!force_retain && after.is_none()).then_some(limit.min(1024));
                    let populated = (|| {
                        let reservation = owner.reserve(time)?;
                        let built = self.populate_count_result(
                            CountSource {
                                members,
                                conjunction,
                                declared,
                            },
                            &reservation,
                            inline_limit,
                            lookups,
                            work,
                        )?;
                        match built {
                            PopulatedBuild::Inline(rows) => Ok(Populated::Inline(Arc::new(rows))),
                            PopulatedBuild::Retained(built) => {
                                let orders = members
                                    .iter()
                                    .map(|member| Order::of(member, declared))
                                    .collect();
                                Ok(Populated::Retained(reservation.commit(
                                    *built,
                                    request.clone(),
                                    origin.clone(),
                                    orders,
                                    schema.clone(),
                                    time.now() + owner.policy.lifetime,
                                )))
                            }
                        }
                    })();
                    let population = population.as_ref().expect("leader population");
                    let keep_claim = matches!(populated, Ok(Populated::Retained(_)));
                    if !keep_claim && _claim.is_some() {
                        // Unregister from `state.populations` before waking
                        // followers so a follower that must re-run with
                        // `force_retain = true` never observes this completed
                        // inline or failed population still in the map.
                        let mut state = owner.lock()?;
                        if state
                            .populations
                            .get(&pop_key)
                            .is_some_and(|entry| Arc::ptr_eq(entry, population))
                        {
                            state.populations.remove(&pop_key);
                        }
                    }
                    *population
                        .value
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(populated.clone());
                    population.changed.notify_all();
                    if !keep_claim {
                        _claim = None;
                    }
                    populated?
                }
                None => population
                    .as_ref()
                    .expect("following population")
                    .wait(self.deadline)?,
            };
            match populated {
                Populated::Retained(retained) => break retained,
                Populated::Inline(rows) => {
                    let after_key = after.map(tuple_key);
                    let filtered: Vec<Tally> = rows
                        .iter()
                        .filter(|(k, _)| {
                            after_key
                                .as_ref()
                                .is_none_or(|bound| k.as_slice() > bound.as_slice())
                        })
                        .map(|(_, tally)| tally.clone())
                        .collect();
                    if filtered.len() <= limit {
                        return Ok(TallyPage {
                            rows: filtered,
                            next: None,
                            result_id: None,
                        });
                    }
                    // A follower with a smaller limit needs a cursor; materialize
                    // a retained result on the next iteration.
                    force_retain = true;
                }
            }
        };
        let page = self.result_page(&retained, limit, after, lookups, work, time)?;
        if page.next.is_some() && !lookups.capture_results {
            let mut state = owner.lock()?;
            state
                .entries
                .entry(retained.id.clone())
                .or_insert_with(|| Arc::clone(&retained));
        }
        let id = page.next.as_ref().map(|_| retained.id.clone());
        if (lookups.capture_results || page.next.is_none())
            && !owner.lock()?.entries.contains_key(&retained.id)
        {
            retained.retire();
        }
        Ok(TallyPage {
            rows: page.rows,
            next: page.next,
            result_id: id,
        })
    }

    fn result_page(
        &self,
        retained: &Arc<Retained>,
        limit: usize,
        after: Option<&[GroupEntry]>,
        lookups: &mut Lookups,
        work: &mut CountWork,
        time: CountTime,
    ) -> Result<KeysetPage<Tally>, PageRefusal> {
        if time.now() >= retained.deadline || !retained.healthy.load(Ordering::Acquire) {
            return Err(PageRefusal::CountCursorExpired);
        }
        self.with_result_reader(retained, |db| {
            #[cfg(feature = "induced-failure")]
            crate::faults::before_result_page();
            let labels = (0..retained.orders.len())
                .map(|at| format!("label{at}"))
                .collect::<Vec<_>>()
                .join(", ");
            let key = after.map(tuple_key).unwrap_or_default();
            let rows = result_rows_checked(
                db,
                CountResultStatement::Page,
                format!(
                    "SELECT {labels}, count FROM result WHERE tuple > ?1 ORDER BY tuple LIMIT ?2"
                ),
                vec![Value::Blob(key), Value::Integer((limit + 1) as i64)],
                lookups,
                work,
                |row| {
                    let group = (0..retained.orders.len())
                        .map(|at| read_entry(row, at))
                        .collect::<rusqlite::Result<Vec<GroupEntry>>>()?;
                    Ok(Tally::new(group, row.get::<_, u64>(retained.orders.len())?))
                },
                Some(&retained.healthy),
            )?;
            work.tallies_read += rows.len() as u64;
            if time.now() >= retained.deadline {
                return Err(PageRefusal::CountCursorExpired);
            }
            Ok(KeysetPage::cut(rows, limit, Stepped::default()))
        })
    }

    fn with_result_reader<T>(
        &self,
        retained: &Arc<Retained>,
        read: impl FnOnce(&TemporaryDatabase) -> Result<T, PageRefusal>,
    ) -> Result<T, PageRefusal> {
        let file = retained.file.as_ref().ok_or_else(|| {
            retained.healthy.store(false, Ordering::Release);
            failed("the result has no reopenable storage")
        })?;
        let open = || {
            file.open_reader().map_err(|error| match &error {
                norn_db::TemporaryReadError::Lost { .. } => {
                    retained.healthy.store(false, Ordering::Release);
                    PageRefusal::CountCursorExpired
                }
                norn_db::TemporaryReadError::Failed(norn_db::DbError::Damaged { .. }) => {
                    retained.healthy.store(false, Ordering::Release);
                    failed(error)
                }
                _ => failed(error),
            })
        };
        let mut grant = self.grant.borrow_mut();
        let Some(grant) = grant.as_mut() else {
            return read(&open()?);
        };
        let group = grant.group.clone();
        let resource = grant
            .scratch
            .as_mut()
            .ok_or(PageRefusal::CountResultCapacity {
                retry_after_millis: None,
            })?;
        let budget = resource
            .budget()
            .ok_or_else(|| failed("the read budget has ended"))?;
        let pool = {
            let mut pools = retained
                .pools
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            pools.retain(|pool| pool.is_live());
            if let Some(pool) = pools
                .iter()
                .find(|pool| pool.budget.ptr_eq(&Arc::downgrade(&budget)))
            {
                pool.clone()
            } else {
                let pool = budget.pool(group, crate::read_budget::Kind::Scratch);
                pools.push(pool.clone());
                pool
            }
        };
        if resource.pool != pool.id {
            if let Some(warm) = budget.take_idle(pool.id) {
                let previous = std::mem::replace(resource, warm);
                budget.put(previous);
            } else {
                drop(resource.item.take());
                resource.pool = pool.id;
            }
        }
        if resource.item.is_none() {
            let database = open()?;
            budget.opened();
            resource.item = Some(crate::read_budget::Cached::Scratch {
                database,
                _owner: retained.clone(),
            });
        } else {
            budget.reused();
        }
        match resource.item.as_ref().expect("result reader acquired") {
            crate::read_budget::Cached::Scratch { database, .. } => read(database),
            _ => unreachable!("scratch allowance contains a scratch reader"),
        }
    }

    fn populate_count_result(
        &self,
        source: CountSource<'_, '_>,
        reservation: &Reservation,
        inline_limit: Option<usize>,
        lookups: &mut Lookups,
        work: &mut CountWork,
    ) -> Result<PopulatedBuild, PageRefusal> {
        let CountSource {
            members,
            conjunction,
            declared,
        } = source;
        let budget = reservation.limit;
        // A label column has no declared type, so it keeps a special group's
        // integer apart from the text of a value spelled as that integer.
        let labels_ddl = (0..members.len())
            .map(|at| format!("label{at}"))
            .collect::<Vec<_>>()
            .join(", ");
        let placeholders = (1..=members.len() + 2)
            .map(|at| format!("?{at}"))
            .collect::<Vec<_>>()
            .join(", ");
        let insert_sql = format!("INSERT INTO result VALUES ({placeholders})");

        let capture_results = lookups.capture_results;
        let open_temp = |ran_out: &mut Vec<Ran>,
                         work: &mut CountWork|
         -> Result<TemporaryDatabase, PageRefusal> {
            {
                let mut grant = self.grant.borrow_mut();
                if let Some(grant) = grant.as_mut() {
                    let resource =
                        grant
                            .scratch
                            .as_mut()
                            .ok_or(PageRefusal::CountResultCapacity {
                                retry_after_millis: None,
                            })?;
                    drop(resource.item.take());
                }
            }
            let db = match &self.count_results().directory {
                Some(directory) => {
                    TemporaryDatabase::create_in(directory, 64, budget).map_err(failed)?
                }
                None => return Err(failed("the result directory is not configured")),
            };
            if let Some(budget) = self
                .grant
                .borrow()
                .as_ref()
                .and_then(|grant| grant.source.budget())
            {
                budget.opened();
            }
            for setup in db.opening() {
                let mut ran = record_run(
                    &db,
                    CountResultStatement::Configure,
                    setup.sql.clone(),
                    Vec::new(),
                    capture_results,
                )?;
                ran.stepped = Stepped {
                    full_scan_steps: setup.full_scan_steps,
                    sorts: setup.sorts,
                    vm_steps: setup.vm_steps,
                };
                work.statements += 1;
                work.stepped(ran.stepped);
                ran_out.push(ran);
            }
            control_into(
                &db,
                CountResultStatement::Create,
                &format!(
                    "CREATE TABLE result (tuple BLOB PRIMARY KEY NOT NULL, count INTEGER NOT NULL, {labels_ddl}) WITHOUT ROWID"
                ),
                capture_results,
                ran_out,
                work,
            )?;
            control_into(
                &db,
                CountResultStatement::Begin,
                "BEGIN",
                capture_results,
                ran_out,
                work,
            )?;
            Ok(db)
        };

        const SPILL_BATCH: usize = 64;
        type BufferedTally = (Vec<u8>, i64, Vec<GroupEntry>);

        let mut setup_ran: Vec<Ran> = Vec::new();
        let mut setup_at: Option<usize> = None;
        let mut db = if inline_limit.is_none() {
            Some(open_temp(&mut lookups.ran, work)?)
        } else {
            None
        };
        let mut buffered: Vec<BufferedTally> = Vec::with_capacity(inline_limit.unwrap_or(0));
        let mut spill_batch: Vec<BufferedTally> = Vec::new();
        let mut insert_values: Vec<Value> = Vec::with_capacity(members.len() + 2);
        let mut inserted: Option<Ran> = None;
        let mut insertion_at = None;
        let orders = members
            .iter()
            .map(|member| Order::of(member, declared))
            .collect::<Vec<_>>();
        let mut stream_failure = None;
        let mut spilled_statements = 0u64;
        let mut spilled_stepped = Stepped::default();
        let execute_one = |database: &TemporaryDatabase,
                           stmt: &mut rusqlite::Statement<'_>,
                           inserted: &mut Option<Ran>,
                           spilled_statements: &mut u64,
                           values: &mut Vec<Value>,
                           key: Vec<u8>,
                           count: i64,
                           labels: Vec<GroupEntry>|
         -> Result<(), PageRefusal> {
            values.clear();
            values.push(Value::Blob(key));
            values.push(Value::Integer(count));
            values.extend(labels.iter().map(entry_value));
            if inserted.is_none() {
                let mut ran = record_run(
                    database,
                    CountResultStatement::Insert,
                    insert_sql.clone(),
                    values.clone(),
                    capture_results,
                )?;
                ran.executions = 0;
                *inserted = Some(ran);
            }
            let executed = stmt.execute(params_from_iter(values.iter()));
            // Record executed statements even when `execute` fails (e.g.
            // `SQLITE_FULL`) so count work reflects the attempted insert.
            inserted.as_mut().expect("insert recorded").executions += 1;
            *spilled_statements += 1;
            executed.map_err(scratch_error)?;
            Ok(())
        };
        let flush_batch = |database: &TemporaryDatabase,
                           inserted: &mut Option<Ran>,
                           spilled_statements: &mut u64,
                           spilled_stepped: &mut Stepped,
                           values: &mut Vec<Value>,
                           rows: &mut dyn Iterator<Item = BufferedTally>|
         -> Result<(), PageRefusal> {
            let mut stmt = database
                .connection()
                .prepare_cached(&insert_sql)
                .map_err(scratch_error)?;
            Stepped::reset(&stmt);
            let mut outcome = Ok(());
            for (key, count, labels) in rows {
                if let Err(error) = execute_one(
                    database,
                    &mut stmt,
                    inserted,
                    spilled_statements,
                    values,
                    key,
                    count,
                    labels,
                ) {
                    outcome = Err(error);
                    break;
                }
            }
            spilled_stepped.add(Stepped::of(&stmt));
            outcome
        };
        if !conjunction.matches_nothing {
            let parts = conjunction.filters.iter().collect::<Vec<_>>();
            let probes_start = lookups.ran.len();
            let driver = self.matched_driver(&parts, 1, &mut lookups.ran)?;
            for ran in &lookups.ran[probes_start..] {
                work.stepped(ran.stepped);
            }
            for statement in [
                CountStatement::UnvaluedLead(members[0].shape),
                CountStatement::ValuedLead(members[0].shape),
            ] {
                let source = Ran::new(
                    statement,
                    compose_tallies(&Tallies {
                        statement,
                        members,
                        after: None,
                        filters: &conjunction.filters,
                        unknown_fields: None,
                        driver,
                        by_document: false,
                        past: None,
                        until: None,
                        rows: None,
                        offset: 0,
                    }),
                )
                .narrowed_by(
                    conjunction
                        .filters
                        .iter()
                        .map(|filter| filter.shape())
                        .collect(),
                );
                let source_start = lookups.ran.len();
                let parse_row = |row: &Row<'_>| -> Result<BufferedTally, PageRefusal> {
                    let damaged = |error| {
                        PageRefusal::from(crate::error::sql("reading complete tallies", error))
                    };
                    let labels = members
                        .iter()
                        .enumerate()
                        .map(|(column, member)| member.shape.read_entry(row, column))
                        .collect::<rusqlite::Result<Vec<GroupEntry>>>()
                        .map_err(damaged)?;
                    let count: i64 = row.get(members.len()).map_err(damaged)?;
                    let places = orders
                        .iter()
                        .zip(&labels)
                        .map(|(order, entry)| {
                            order.place(entry).ok_or_else(|| {
                                PageRefusal::from(crate::StoreError::Damaged {
                                    what: format!(
                                        "a tally's label {entry:?} is no place in its order"
                                    ),
                                })
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    let key = tuple_key(&places);
                    Ok((key, count, labels))
                };
                let stream = if let Some(database) = db.as_ref() {
                    // Already spilled or inline-disabled: prepare INSERT once
                    // for the entire source stream and collect step counters
                    // once at the end.
                    let mut stmt = database
                        .connection()
                        .prepare(&insert_sql)
                        .map_err(scratch_error)?;
                    Stepped::reset(&stmt);
                    let streamed = self.stream_statement(&mut lookups.ran, source, |row| {
                        let (key, count, labels) = parse_row(row)?;
                        work.tallies_read += 1;
                        execute_one(
                            database,
                            &mut stmt,
                            &mut inserted,
                            &mut spilled_statements,
                            &mut insert_values,
                            key,
                            count,
                            labels,
                        )
                    });
                    spilled_stepped.add(Stepped::of(&stmt));
                    streamed
                } else {
                    self.stream_statement(&mut lookups.ran, source, |row| {
                        let (key, count, labels) = parse_row(row)?;
                        work.tallies_read += 1;
                        if db.is_none()
                            && let Some(cap) = inline_limit
                            && buffered.len() < cap
                        {
                            buffered.push((key, count, labels));
                            return Ok::<_, PageRefusal>(());
                        }
                        // Spill in bounded batches (`O(inline_limit + SPILL_BATCH)`)
                        // while reusing one prepared INSERT per batch.
                        spill_batch.push((key, count, labels));
                        if db.is_none() || spill_batch.len() >= SPILL_BATCH {
                            let database = match db.as_ref() {
                                Some(database) => database,
                                None => db.insert(open_temp(&mut setup_ran, work)?),
                            };
                            let mut rows = buffered.drain(..).chain(spill_batch.drain(..));
                            flush_batch(
                                database,
                                &mut inserted,
                                &mut spilled_statements,
                                &mut spilled_stepped,
                                &mut insert_values,
                                &mut rows,
                            )?;
                        }
                        Ok::<_, PageRefusal>(())
                    })
                };
                for ran in &lookups.ran[source_start..] {
                    work.stepped(ran.stepped);
                }
                if stream.is_ok() && !spill_batch.is_empty() {
                    let flush_result = (|| -> Result<(), PageRefusal> {
                        let database = match db.as_ref() {
                            Some(database) => database,
                            None => db.insert(open_temp(&mut setup_ran, work)?),
                        };
                        let mut rows = buffered.drain(..).chain(spill_batch.drain(..));
                        flush_batch(
                            database,
                            &mut inserted,
                            &mut spilled_statements,
                            &mut spilled_stepped,
                            &mut insert_values,
                            &mut rows,
                        )
                    })();
                    if let Err(error) = flush_result {
                        if setup_at.is_none() && !setup_ran.is_empty() {
                            setup_at = Some(source_start + 1);
                        }
                        if insertion_at.is_none() && inserted.is_some() {
                            insertion_at = Some(source_start + 1);
                        }
                        stream_failure = Some(error);
                        break;
                    }
                }
                if setup_at.is_none() && !setup_ran.is_empty() {
                    setup_at = Some(source_start + 1);
                }
                if insertion_at.is_none() && inserted.is_some() {
                    insertion_at = Some(source_start + 1);
                }
                match stream {
                    Ok(()) => {}
                    Err(StreamFailure::Source(error)) => {
                        stream_failure = Some(PageRefusal::from(crate::error::sql(
                            "aggregating a retained count",
                            error.into_inner(),
                        )));
                        break;
                    }
                    Err(StreamFailure::Consumer(error)) => {
                        stream_failure = Some(error);
                        break;
                    }
                }
            }
        }
        if !setup_ran.is_empty() {
            let at = setup_at.expect("deferred scratch setup position");
            let shifted = setup_ran.len();
            lookups.ran.splice(at..at, setup_ran);
            if let Some(insert_pos) = insertion_at.as_mut()
                && *insert_pos >= at
            {
                *insert_pos += shifted;
            }
        }
        if let Some(mut ran) = inserted {
            ran.stepped = spilled_stepped;
            work.statements += spilled_statements;
            work.stepped(ran.stepped);
            lookups
                .ran
                .insert(insertion_at.expect("first insertion position"), ran);
        }
        if let Some(error) = stream_failure {
            return Err(error);
        }
        let Some(db) = db else {
            buffered.sort_by(|left, right| left.0.cmp(&right.0));
            let rows = buffered
                .into_iter()
                .map(|(key, count, labels)| {
                    let count = u64::try_from(count).map_err(|_| {
                        PageRefusal::from(crate::StoreError::Damaged {
                            what: format!("a count tally is negative ({count})"),
                        })
                    })?;
                    Ok((key, Tally::new(labels, count)))
                })
                .collect::<Result<Vec<_>, PageRefusal>>()?;
            return Ok(PopulatedBuild::Inline(rows));
        };
        control(&db, CountResultStatement::Commit, "COMMIT", lookups, work)?;
        let pages = result_rows(
            &db,
            CountResultStatement::Size,
            "PRAGMA page_count".to_string(),
            Vec::new(),
            lookups,
            work,
            |row| row.get::<_, u64>(0),
        )?
        .remove(0);
        let id = result_rows(
            &db,
            CountResultStatement::Identity,
            "SELECT lower(hex(randomblob(16)))".to_string(),
            Vec::new(),
            lookups,
            work,
            |row| row.get::<_, String>(0),
        )?
        .remove(0);
        Ok(PopulatedBuild::Retained(Box::new(BuiltResult {
            database: db,
            bytes: pages * 4096,
            id,
        })))
    }
}
impl Retained {
    fn retire(&self) {
        let pools = self
            .pools
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for pool in pools {
            pool.retire();
            if let Some(budget) = pool.budget.upgrade() {
                budget.drain();
            }
        }
    }
    fn answer(&self, page: KeysetPage<Tally>, moved: Vec<Moved>, work: CountWork) -> Counted {
        let next = page.next.map(|last| {
            Cursor::retained_count(
                self.origin.snapshot.clone(),
                self.request.by.iter().cloned(),
                last.group,
                &self.id,
                &self.digest,
            )
        });
        Counted {
            summary: None,
            tallies: page.rows,
            next,
            moved,
            unsatisfied: self.origin.unsatisfied.clone(),
            advisories: self.origin.advisories.clone(),
            snapshot: self.origin.snapshot.clone(),
            work,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DerivationVersion, Store, StoredPathOrder};
    use norn_testkit::scratch::Scratch;
    use norn_wire::{GroupKey, VaultAddress, VaultName};

    #[test]
    fn reservations_storage_error_and_empty_selection_reclaim() {
        use crate::{Change, DocumentFacts, DocumentPath, FrontmatterValue, IncrementProvenance};
        use norn_wire::Predicate;

        // SQLITE_FULL keeps the storage-full refusal in every phase.
        let error = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL),
            None,
        );
        assert_eq!(scratch_error(error), PageRefusal::CountResultStorageFull);

        // Reservations price inflight slots and bytes and release on drop.
        let owner = Arc::new(CountResults::new(CountRetentionPolicy {
            max_results: 2,
            max_result_bytes: Some(16384),
            total_bytes: Some(24576),
            ..CountRetentionPolicy::default()
        }));
        let time = CountTime::new(Instant::now());
        let first = owner.reserve(time).unwrap();
        let second = owner.reserve(time).unwrap();
        assert_eq!(first.limit, Some(16384));
        assert_eq!(second.limit, Some(8192));
        assert!(matches!(
            owner.reserve(time),
            Err(PageRefusal::CountResultCapacity { .. })
        ));
        drop(first);
        let replacement = owner.reserve(time).unwrap();
        assert_eq!(replacement.limit, Some(16384));
        drop((second, replacement));
        assert_eq!(owner.lock().unwrap().occupied, 0);
        assert_eq!(owner.lock().unwrap().slots, 0);
        let too_small = Arc::new(CountResults::new(CountRetentionPolicy {
            max_result_bytes: Some(4096),
            ..CountRetentionPolicy::default()
        }));
        assert!(matches!(
            too_small.reserve(time),
            Err(PageRefusal::CountResultTooLarge { max_bytes: 4096 })
        ));

        // An empty multi-key selection reclaims expired retained results.
        let scratch = Scratch::new("count-empty-expiry");
        let mut store = Store::open(
            scratch.join("store.sqlite3"),
            StoredPathOrder::Sensitive,
            DerivationVersion::new(1),
        )
        .unwrap();
        let model = ContentModel::none();
        let changes = (0..32).map(|at| {
            Change::Upsert(
                DocumentFacts::new(
                    DocumentPath::new(&format!("{at}.md")).unwrap(),
                    format!("h{at}"),
                    "body",
                    4,
                )
                .with_frontmatter(
                    Some(FrontmatterValue::Map(vec![
                        (
                            "a".to_string(),
                            FrontmatterValue::String(format!("{at}-{}", "x".repeat(4096))),
                        ),
                        (
                            "b".to_string(),
                            FrontmatterValue::String("constant".to_string()),
                        ),
                    ])),
                    &model,
                ),
            )
        });
        store
            .begin_request()
            .apply_increment(IncrementProvenance::Derived, changes, &[], &model)
            .unwrap();
        let reader = Arc::new(store.open_reader().reader.unwrap());
        let snapshot = reader.try_take().unwrap().establish().unwrap();
        let params = CountParams::new(VaultAddress::name(VaultName::new("test").unwrap()))
            .with_by([GroupKey::field("a"), GroupKey::field("b")])
            .with_limit(2);
        let at = Instant::now();
        let first = snapshot.count_with_time(&params, &model, at).unwrap();
        assert!(first.next.is_some());
        {
            let state = snapshot.count_results().lock().unwrap();
            assert_eq!(state.slots, 1);
            assert!(state.occupied > 0);
        }
        let empty = params.with_predicates([Predicate::equal_to("not-present", "absent")]);
        assert!(
            snapshot
                .count_with_time(&empty, &model, at + Duration::from_secs(601))
                .unwrap()
                .tallies
                .is_empty()
        );
        let state = snapshot.count_results().lock().unwrap();
        assert!(state.entries.is_empty());
        assert_eq!(state.slots, 0);
        assert_eq!(state.occupied, 0);
    }

    #[test]
    fn unavailable_and_broken_scratch_results_do_not_damage_the_source() {
        let model = ContentModel::none();
        let base = CountParams::new(VaultAddress::name(VaultName::new("test").unwrap()));

        // Unavailable scratch result falls back to a fresh source page.
        {
            let scratch = Scratch::new("count-unavailable-first-page");
            let store = Store::open(
                scratch.join("store.sqlite3"),
                StoredPathOrder::Sensitive,
                DerivationVersion::new(1),
            )
            .unwrap();
            let reader = Arc::new(store.open_reader().reader.unwrap());
            let snapshot = reader.try_take().unwrap().establish().unwrap();
            let reading = snapshot.count(&base, &model).unwrap().snapshot;
            let params = base
                .clone()
                .with_by([GroupKey::field("one"), GroupKey::field("two")]);
            let owner = snapshot.count_results();
            let result = owner
                .reserve(CountTime::new(Instant::now()))
                .unwrap()
                .commit(
                    BuiltResult {
                        database: TemporaryDatabase::open(64, None).unwrap(),
                        bytes: 0,
                        id: "unavailable".to_string(),
                    },
                    binding(&params),
                    CountOrigin {
                        snapshot: reading,
                        unsatisfied: Vec::new(),
                        advisories: Vec::new(),
                    },
                    vec![Order::Raw, Order::Raw],
                    None,
                    Instant::now() + Duration::from_secs(600),
                );
            owner
                .lock()
                .unwrap()
                .entries
                .insert(result.id.clone(), Arc::clone(&result));
            let answer = snapshot
                .count(&params, &model)
                .expect("a fresh first page falls back to its source");
            assert!(answer.tallies.is_empty());
            assert!(!result.healthy.load(Ordering::Acquire));
        }

        // Broken retained result fails the cursor, expires it, and leaves source reads intact.
        {
            let scratch = Scratch::new("count-broken-result");
            let store = Store::open(
                scratch.join("store.sqlite3"),
                StoredPathOrder::Sensitive,
                DerivationVersion::new(1),
            )
            .unwrap();
            let reader = Arc::new(store.open_reader().reader.unwrap());
            let snapshot = reader.try_take().unwrap().establish().unwrap();
            let params = base
                .clone()
                .with_by([GroupKey::field("one"), GroupKey::field("two")])
                .with_limit(1);
            let owner = snapshot.count_results();
            let result = owner
                .reserve(CountTime::new(Instant::now()))
                .unwrap()
                .commit(
                    BuiltResult {
                        database: TemporaryDatabase::open(64, None).unwrap(),
                        bytes: 0,
                        id: "broken".to_string(),
                    },
                    binding(&params),
                    CountOrigin {
                        snapshot: Reading::new("epoch", 0, None, None),
                        unsatisfied: Vec::new(),
                        advisories: Vec::new(),
                    },
                    vec![Order::Raw, Order::Raw],
                    None,
                    Instant::now() + Duration::from_secs(600),
                );
            let cursor = Cursor::retained_count(
                result.origin.snapshot.clone(),
                base.by.iter().cloned(),
                vec![GroupEntry::missing(), GroupEntry::missing()],
                &result.id,
                &result.digest,
            );
            owner
                .lock()
                .unwrap()
                .entries
                .insert(result.id.clone(), Arc::clone(&result));
            let params = params.with_after(cursor);
            assert!(matches!(
                snapshot.count(&params, &model),
                Err(PageRefusal::CountResultFailed { .. })
            ));
            assert!(matches!(
                snapshot.count(&params, &model),
                Err(PageRefusal::CountCursorExpired)
            ));
            assert!(snapshot.count(&base, &model).is_ok());
            drop(result);
            assert_eq!(owner.lock().unwrap().slots, 0);
        }
    }
}
