//! Waiting for a condition to hold, under a bound the call site declared.
//!
//! [`wait_until`] polls a condition until it holds or its budget runs out.
//! It is the sibling of the wait in [`crate::process`]: that one bounds a
//! child process's run, and this one bounds an in-process wait for state to
//! converge.
//!
//! # The budget is always declared
//!
//! There is no ambient default. [`Budget`] has no `Default`, and no constant
//! here supplies one: every wait names its bound at the call site, or takes
//! it from a [`Convergence`] the suite declared and threaded in. A crate-wide
//! default is the shape this forbids — one number governing waits nobody
//! wrote it for, which no call site can tune and every call site inherits.
//!
//! # Condition-precise, deadline-generous
//!
//! Precision belongs to the condition; slack belongs to both bounds. **A
//! bound here answers whether the state ever converged, and nothing about how
//! quickly.** A suite that wants the settle time asserts it itself, as its own
//! measurement, under the lane rules its evidence kind belongs to. A work
//! bound set near the time convergence usually takes makes machine speed a
//! test result.
//!
//! The probe bound is sized the same way, and it is the easier of the two to
//! write too tight, because it is a bar on a single sample: one evaluation
//! that meets a cold cache or a collection pause fails the whole wait as
//! [`FailureKind::ProbeOverran`], however much work bound was left. So size it
//! for the slowest evaluation the probe could plausibly make, not the typical
//! one. What it is there to catch is a probe whose cost is structurally wrong
//! — a scan where a lookup was meant — and that reads as overrun at any
//! generous bound.
//!
//! So the condition is written exactly — the precise set of paths, the exact
//! row — and both bounds are written loose.
//!
//! A single probe-bound breach in CI is read as the runner before it is read
//! as the probe. A probe takes a reading and returns, so an evaluation that
//! passed its bound once says the runner did not schedule the process for that
//! long: ruled 2026-09-21, the run is a non-qualifying evidence source on its
//! own timing, and the flake ledger's `class-a-probe-bound` entry records each
//! rerun of it. A run that also breached a work bound is not cleared that way,
//! because the work-bound breach is its own reading. A structurally expensive
//! probe breaches its bound run after run, and those records are what show it.
//!
//! # The work bound is not the probe bound
//!
//! [`Budget`] carries two bounds over two different things. The **work
//! bound** is how long the condition may take to become true. The **probe
//! bound** is how long one evaluation of that condition may take. They are
//! separate because a probe that is itself slow otherwise consumes the work
//! bound and reports as a condition that never converged, which is a wrong
//! diagnosis of a real defect: [`FailureKind::ProbeOverran`] names the slow
//! probe instead.
//!
//! **The bounds observe; they do not preempt.** A probe that begins inside
//! the work bound runs to completion, and a condition it observes to hold is
//! a success however late that lands — including an evaluation that passed the
//! probe bound while it ran, because a subject that converged failing its wait
//! is a false negative no budget can settle. Both bounds are read between
//! evaluations, on an evaluation that has already returned.
//!
//! # A probe returns, and that part is the call site's
//!
//! Observing rather than preempting is what leaves this constraint with the
//! caller. [`wait_until`] runs the probe on the calling thread, so a probe
//! that never returns — a lock it never gets, a read on a pipe nothing writes
//! — hangs the wait past both of its bounds, which are only ever read after an
//! evaluation returns. That is the outcome the rest of this module rules out,
//! and here it is an accepted limitation rather than a case handled: the run
//! ends on the runner's own timeout, naming neither a bound nor a state. So a
//! probe takes a reading and returns. It does not wait inside itself, and
//! anything it calls that could block carries a bound of its own.
//!
//! # A wait that brackets other waits outlives them
//!
//! Some waits are held open on purpose. A case that blocks a subject at a gate
//! — a fake that parks its job thread until the case says go — is waiting
//! inside the subject while the case runs a sequence of waits of its own
//! outside it. Those two waits are not peers: **the held-open wait's budget
//! strictly dominates the sum of the outer waits it brackets.**
//!
//! **No nested wait shares a flat constant with a sequence it must outlive.**
//! A suite with one number for every wait puts the hold and the sequence on
//! equal budgets, and the hold then lets go partway through the sequence it was
//! opened to bracket. The subject resumes under a case that is still asserting
//! the subject is parked, and the failure lands somewhere else entirely — on
//! the next assertion, on a later case, or nowhere on a machine that happened
//! to be quick.
//!
//! [`Budget::dominating`] is how the two are related: the held-open wait
//! derives its budget from the same budget the outer waits obey, over the
//! count of them it brackets. Deriving is the point — a second independent
//! constant is the same defect with two numbers to keep in step.
//!
//! # An outcome is the condition; the batches are what a wait pumps
//!
//! [`absorb_until`] is [`wait_until`] for a subject that only makes progress
//! when something is taken off it and applied. **The unit a subject reports in
//! is not the unit an outcome arrives in**: a source is free to split one
//! change across as many reports as it likes and in any order, so a wait that
//! takes one report, applies it, and asserts the outcome after the wait is
//! asserting that the split did not happen. When it does happen the case fails
//! against a state the next report settles, which is a statement about
//! granularity wearing the costume of a defect in the subject.
//!
//! So the outcome is the condition and the reports are what the wait pumps.
//! [`Absorbed`] is what the pump has taken, for the conditions that ask about
//! the reports rather than about the subject, and it renders into every pending
//! observation so a wait that expires says what had arrived by then.
//!
//! # A failure says what it saw
//!
//! [`Observed::Pending`] carries the state that was seen, so a
//! [`WaitFailure`] names the bound it passed and the last observation
//! together. A bare timeout — a failure reporting only that time ran out — is
//! unrepresentable here, because the type does not let a condition report
//! "not yet" without saying what "not yet" looked like.
//!
//! # Unbounded waiting is not offered
//!
//! There is no wait that runs on while the condition keeps making progress.
//! A progress heartbeat trades a wrong deadline for a starvation nobody
//! diagnoses: the run ends when the runner's own timeout kills it, and that
//! failure names neither a bound nor a state. A hard bound carrying a rich
//! failure payload is what this module offers in its place, for every probe
//! that returns.

use std::collections::BTreeSet;
use std::fmt;
use std::time::{Duration, Instant};

use crate::poll;

/// The widest gap [`wait_until`] leaves between two questions.
///
/// The gap starts short and doubles to this, so a wait notices what it was
/// waiting for up to this late. A suite that reads a clock off a poll carries
/// this as the granularity of its reading: the event it timed happened
/// somewhere in the gap before the poll that saw it.
pub const LONGEST_POLL_GAP: Duration = poll::LONGEST_GAP;

/// What a failure reports for a pending observation that named no state.
///
/// [`Observed::Pending`] carries a state so that no failure is a bare
/// timeout. An empty string is that shape smuggled back in — a diagnostic
/// ending in a colon and nothing — so it is replaced by a phrase that at least
/// says which side failed to report.
const UNREPORTED_STATE: &str = "(no state reported)";

/// The two bounds a wait obeys.
///
/// # No ambient default
///
/// `Budget` has no `Default`. A budget is written at the call site or derived
/// from a [`Convergence`], so the number a wait obeys is one somebody chose
/// for that wait.
///
/// ```
/// use std::time::Duration;
///
/// use norn_testkit::wait::Budget;
///
/// let declared = Budget::new(Duration::from_secs(2), Duration::from_millis(200));
/// assert_eq!(declared.work(), Duration::from_secs(2));
/// assert_eq!(declared.probe(), Duration::from_millis(200));
/// ```
///
/// The default this type does not have, spelled out so that gaining one
/// fails. The example above pins the same path, so a rename breaks that one
/// rather than leaving this one passing for the wrong reason.
///
/// ```compile_fail
/// use norn_testkit::wait::Budget;
///
/// let ambient = Budget::default();
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Budget {
    work: Duration,
    probe: Duration,
}

impl Budget {
    /// A budget of `work` for the condition to become true, and `probe` for
    /// any single evaluation of it.
    pub const fn new(work: Duration, probe: Duration) -> Self {
        Budget { work, probe }
    }

    /// How long the condition has to become true.
    pub const fn work(&self) -> Duration {
        self.work
    }

    /// How long one evaluation of the condition may take.
    pub const fn probe(&self) -> Duration {
        self.probe
    }

    /// A budget that strictly dominates `waits` waits on this one.
    ///
    /// A wait held open across a sequence of other waits takes its bound from
    /// here, so the two are one number apart rather than two numbers to keep
    /// in step. `waits` of them run for at most `waits` times this work bound,
    /// and the derived bound is one whole wait wider than that — margin enough
    /// for what happens between the waits, and strict, so the hold is never
    /// the thing that expires first.
    ///
    /// The probe bound carries over unchanged: what a held-open wait brackets
    /// says how long it may wait, and nothing about how expensive one look at
    /// its own gate is.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use norn_testkit::wait::Budget;
    ///
    /// let outer = Budget::new(Duration::from_secs(10), Duration::from_millis(250));
    /// let held_open = outer.dominating(2);
    /// assert!(held_open.work() > outer.work() * 2);
    /// assert_eq!(held_open.probe(), outer.probe());
    /// ```
    ///
    /// The multiplication saturates, so an absurd count yields an absurd bound
    /// rather than a wrapped small one — a hold that expires at once is
    /// exactly the defect this exists to rule out.
    pub fn dominating(&self, waits: u32) -> Budget {
        Budget::new(
            self.work.saturating_mul(waits.saturating_add(1)),
            self.probe,
        )
    }
}

/// A suite's convergence budget, stated as a floor plus an allowance per
/// change.
///
/// Convergence budgets derive from the changed set. A flat constant is wrong
/// in both directions at once: sized for a large churn it hides a hang on a
/// small one, and sized for a small churn it fails on a large one for no
/// reason but volume. So a suite declares the floor, the per-change
/// allowance, and the probe bound once, and each call site derives its budget
/// from the changes it actually made.
///
/// ```
/// use std::time::Duration;
///
/// use norn_testkit::wait::Convergence;
///
/// let settling = Convergence::new(
///     Duration::from_secs(2),
///     Duration::from_millis(20),
///     Duration::from_millis(200),
/// );
/// assert_eq!(settling.budget_for(0).work(), Duration::from_secs(2));
/// assert_eq!(settling.budget_for(50).work(), Duration::from_secs(3));
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Convergence {
    floor: Duration,
    per_change: Duration,
    probe: Duration,
}

impl Convergence {
    /// A budget of at least `floor`, growing by `per_change` for every change
    /// waited on, with `probe` bounding one evaluation of the condition.
    pub const fn new(floor: Duration, per_change: Duration, probe: Duration) -> Self {
        Convergence {
            floor,
            per_change,
            probe,
        }
    }

    /// The budget for converging on `changes` changes.
    ///
    /// Both the multiplication and the addition saturate, so a caller that
    /// passes an absurd count gets an absurd budget rather than a wrapped
    /// small one — a wrapped budget would turn a wide churn into a wait that
    /// fails immediately and blames the condition.
    pub fn budget_for(&self, changes: usize) -> Budget {
        let changes = u32::try_from(changes).unwrap_or(u32::MAX);
        Budget::new(
            self.floor
                .saturating_add(self.per_change.saturating_mul(changes)),
            self.probe,
        )
    }

    /// The budget for a changed set of no changes.
    pub const fn floor(&self) -> Duration {
        self.floor
    }

    /// What each change adds to the budget.
    pub const fn per_change(&self) -> Duration {
        self.per_change
    }

    /// How long one evaluation of the condition may take.
    pub const fn probe(&self) -> Duration {
        self.probe
    }
}

/// What one evaluation of the condition saw.
///
/// The `Pending` arm carries the observed state rather than a bare "no",
/// which is what makes every [`WaitFailure`] diagnostic: the last state the
/// condition reported is the state the failure names.
pub enum Observed<T> {
    /// The condition holds, and this is what the wait returns.
    Met(T),
    /// The condition does not hold yet, described as what was seen.
    Pending(String),
}

impl<T> Observed<T> {
    /// The condition does not hold yet, described as what was seen.
    ///
    /// A state worth reading is the caller's part. An empty description is the
    /// one thing the wait fixes up: a failure reports it as
    /// `(no state reported)`, so the diagnostic says a state was missing
    /// instead of trailing off after its colon.
    pub fn pending(state: impl Into<String>) -> Self {
        Observed::Pending(state.into())
    }
}

/// Which bound a wait passed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FailureKind {
    /// The work bound elapsed with the condition never observed to hold.
    Elapsed,
    /// One evaluation of the condition passed the probe bound, and the wait
    /// stopped there rather than spending the rest of the work bound on more
    /// evaluations that cost the same.
    ///
    /// One evaluation is the whole sample: a single slow one ends the wait,
    /// whatever the ones around it cost and whatever work bound is left. That
    /// is why the probe bound is sized for the slowest plausible evaluation
    /// rather than the typical one — across runs this failure reads as "the
    /// probe is structurally too expensive", and a bound tight enough to be
    /// tripped by one unlucky evaluation makes it say that about a probe that
    /// is fine. One occurrence in CI reads as a runner that starved the probe,
    /// as the module documentation sets out.
    ProbeOverran {
        /// How long that evaluation took.
        took: Duration,
    },
}

/// A wait that ended without observing its condition.
///
/// It names the bound it passed and the last state it observed. Both are
/// always present: the bound comes from the [`Budget`] the call site
/// declared, and the state from the last [`Observed::Pending`].
#[derive(Clone, Eq, PartialEq)]
pub struct WaitFailure {
    /// What was being waited for.
    pub what: String,
    /// Which bound was passed.
    pub kind: FailureKind,
    /// The budget the call site declared.
    pub budget: Budget,
    /// How long the wait ran.
    pub elapsed: Duration,
    /// How many times the condition was evaluated.
    pub probes: usize,
    /// The state the last evaluation reported.
    pub last_state: String,
}

/// The diagnostic, which says which bound was passed in words CI reads.
///
/// `.github/scripts/flake-tripwire.sh` tells a probe-bound breach from a
/// work-bound one by these renderings (`stopped at probe` and
/// `work bound after`), and the flake ledger's class-a-probe-bound entry
/// matches the first; `norn --test certification` holds both to this text.
impl fmt::Display for WaitFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let WaitFailure {
            what,
            kind,
            budget,
            elapsed,
            probes,
            last_state,
        } = self;
        match kind {
            FailureKind::Elapsed => write!(
                f,
                "waiting for {what} passed its {:?} work bound after {elapsed:?} and {probes} \
                 probes; last observed: {last_state}",
                budget.work()
            ),
            FailureKind::ProbeOverran { took } => write!(
                f,
                "waiting for {what} stopped at probe {probes}, which took {took:?} and passed its \
                 {:?} probe bound {elapsed:?} into a {:?} work bound; last observed: {last_state}",
                budget.probe(),
                budget.work()
            ),
        }
    }
}

/// The diagnostic, so that unwrapping a failed wait prints it.
impl fmt::Debug for WaitFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for WaitFailure {}

/// Poll `probe` until the condition holds, or `budget` runs out.
///
/// `what` names the condition, and appears in the failure. The probe reports
/// [`Observed::Met`] with whatever the caller wants back, or
/// [`Observed::Pending`] with the state it saw.
///
/// The condition is evaluated at least once, whatever the budget, and once
/// more at the work bound itself — so a condition that becomes true in the
/// last gap between probes is observed rather than missed. A probe that
/// begins inside the work bound is never abandoned: if it reports
/// [`Observed::Met`], the wait succeeded.
///
/// ```
/// use std::time::Duration;
///
/// use norn_testkit::wait::{Budget, Observed, wait_until};
///
/// let mut seen = 0;
/// let count = wait_until(
///     "the third look",
///     Budget::new(Duration::from_secs(5), Duration::from_millis(500)),
///     || {
///         seen += 1;
///         if seen == 3 {
///             Observed::Met(seen)
///         } else {
///             Observed::pending(format!("{seen} looks so far"))
///         }
///     },
/// )
/// .expect("the condition holds well inside the bound");
/// assert_eq!(count, 3);
/// ```
pub fn wait_until<T>(
    what: &str,
    budget: Budget,
    probe: impl FnMut() -> Observed<T>,
) -> Result<T, WaitFailure> {
    let mut gap = poll::FIRST_GAP;
    wait_until_with_pause(what, budget, probe, |left| {
        gap = poll::sleep_gap(gap, left);
    })
}

/// Wait as [`wait_until`] does, with a fixed gap between pending probes.
///
/// Use this for cheap observations whose detection latency matters. Each gap
/// is clamped to the remaining work budget; probe and work bounds, immediate
/// first observation, and failure diagnostics are the same as [`wait_until`].
/// Scheduler delays can still make an observation later than one interval.
///
/// # Panics
///
/// Panics if `interval` is zero, which would busy-poll a pending condition.
pub fn wait_until_with_interval<T>(
    what: &str,
    budget: Budget,
    interval: Duration,
    probe: impl FnMut() -> Observed<T>,
) -> Result<T, WaitFailure> {
    assert!(!interval.is_zero(), "a poll interval must be positive");
    wait_until_with_pause(what, budget, probe, |left| {
        std::thread::sleep(interval.min(left));
    })
}

// Both cadences share the bounds and diagnostics so changing observation
// latency cannot change what a wait accepts or how a failed wait explains it.
fn wait_until_with_pause<T>(
    what: &str,
    budget: Budget,
    mut probe: impl FnMut() -> Observed<T>,
    mut pause: impl FnMut(Duration),
) -> Result<T, WaitFailure> {
    let started = Instant::now();
    let mut probes = 0usize;
    // Written by the first pending observation, and read only after one has
    // happened: every failure path here is downstream of a probe that
    // reported a state.
    let mut last_state: String;

    loop {
        let probe_started = Instant::now();
        let observed = probe();
        let took = probe_started.elapsed();
        probes += 1;

        match observed {
            // The bounds observe and do not preempt: a condition seen to hold
            // is the answer, however long the evaluation that saw it took and
            // however far past either bound it lands. Both bounds are read
            // below, on an evaluation that reported pending.
            Observed::Met(value) => return Ok(value),
            Observed::Pending(state) if state.is_empty() => {
                last_state = UNREPORTED_STATE.to_string();
            }
            Observed::Pending(state) => last_state = state,
        }

        let failure = |kind| WaitFailure {
            what: what.to_string(),
            kind,
            budget,
            elapsed: started.elapsed(),
            probes,
            last_state: last_state.clone(),
        };

        if took > budget.probe() {
            return Err(failure(FailureKind::ProbeOverran { took }));
        }
        let left = budget.work().saturating_sub(started.elapsed());
        if left.is_zero() {
            return Err(failure(FailureKind::Elapsed));
        }
        pause(left);
    }
}

/// Everything an [`absorb_until`] pump has taken and applied so far.
///
/// Two things are recorded, and both are read. The **count** is what a
/// condition asks when the arrival itself is the outcome — a case that wants
/// one more report and does not care what it said. The **facts** are what the
/// reports said about themselves, noted by the caller because only the caller
/// knows the type it took: a condition asks about one by name, and every one
/// of them renders into a pending observation.
///
/// Facts are a set, so a fact ten reports carry is one line in a failure rather
/// than ten, and a fact is a whole rendering rather than a field, because what
/// a report carries belongs to the crate that defined it and not to this one.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Absorbed {
    batches: usize,
    facts: BTreeSet<String>,
}

impl Absorbed {
    /// How many reports the pump has taken and applied.
    pub fn batches(&self) -> usize {
        self.batches
    }

    /// Note what a report said about itself.
    ///
    /// The pump counts the reports, because taking them is its job; what one
    /// said is the caller's to render, because the type is the caller's.
    pub fn note(&mut self, fact: impl Into<String>) {
        self.facts.insert(fact.into());
    }

    /// Whether any report so far carried `fact`.
    pub fn saw(&self, fact: &str) -> bool {
        self.facts.contains(fact)
    }

    /// Whether any report so far carried a fact `judge` accepts.
    ///
    /// [`saw`](Self::saw) asks by name, which is the question a caller that
    /// knows the whole rendering asks. This asks by shape, for a fact that
    /// carries a value inside its rendering — a path a report named — where
    /// what is being asked about is that value rather than the line. The
    /// rendering stays the caller's either way: it wrote the fact, so it is
    /// what reads the value back out.
    pub fn saw_any(&self, mut judge: impl FnMut(&str) -> bool) -> bool {
        self.facts.iter().any(|fact| judge(fact))
    }
}

impl fmt::Display for Absorbed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} absorbed, carrying {:?}", self.batches, self.facts)
    }
}

/// Take reports off `subject` and apply them until `condition` holds.
///
/// Every look asks the condition, takes at most one report, applies it, and
/// asks again. **A condition that already holds ends the wait without taking
/// anything**, so a case's next absorption still has the reports its own change
/// produced.
///
/// The three closures divide by what they know. `take` is the only one that
/// sees the report's type, so it is what notes onto [`Absorbed`] whatever that
/// report said about itself. `apply` puts the report into the subject. The
/// condition reads the subject and the facts together, and it is the only thing
/// that ends the wait.
///
/// `budget`'s probe bound covers one whole take-and-apply rather than one look
/// at a state, because that is what a probe here does. A caller sizing it from
/// a wait that only reads state gets [`FailureKind::ProbeOverran`] blaming a
/// probe for the work this wait exists to drive.
///
/// A failure panics with the wait's own diagnostic: an absorption that never
/// reached its outcome has nothing to hand back but the reports it saw, and
/// [`Absorbed`] is in the diagnostic already.
pub fn absorb_until<S, B>(
    what: &str,
    budget: Budget,
    subject: &mut S,
    mut take: impl FnMut(&mut S, &mut Absorbed) -> Option<B>,
    mut apply: impl FnMut(&mut S, B),
    mut condition: impl FnMut(&mut S, &Absorbed) -> Observed<()>,
) {
    let mut absorbed = Absorbed::default();
    wait_until(what, budget, || {
        if let Observed::Met(()) = condition(subject, &absorbed) {
            return Observed::Met(());
        }
        if let Some(batch) = take(subject, &mut absorbed) {
            absorbed.batches += 1;
            apply(subject, batch);
        }
        match condition(subject, &absorbed) {
            Observed::Met(()) => Observed::Met(()),
            Observed::Pending(state) => Observed::pending(format!("{state}; {absorbed}")),
        }
    })
    .unwrap_or_else(|failure| panic!("{failure}"));
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    /// Budgets small enough to keep the suite quick, and loose enough that
    /// they are hang detectors rather than measurements of this machine.
    const WORK: Duration = Duration::from_millis(50);
    const PROBE: Duration = Duration::from_secs(5);

    fn budget() -> Budget {
        Budget::new(WORK, PROBE)
    }

    /// The phrases `.github/scripts/flake-tripwire.sh` reads a breached bound
    /// by: the probe bound's, then the work bound's.
    const BOUND_PHRASES: [&str; 2] = ["stopped at probe", "work bound after"];

    /// `rendered` as a case here echoes it into its own failure message: each
    /// bound's phrase is spelled with a `·` after its first character, so the
    /// tripwire reads no breached bound in it.
    fn unread(rendered: &str) -> String {
        BOUND_PHRASES
            .iter()
            .fold(rendered.to_owned(), |text, phrase| {
                let (first, rest) = phrase.split_at(1);
                text.replace(phrase, &format!("{first}·{rest}"))
            })
    }

    /// The value of a wait a case expects to succeed, or a panic naming
    /// `expected` and the failure's rendering, [`unread`].
    fn met<T>(outcome: Result<T, WaitFailure>, expected: &str) -> T {
        outcome.unwrap_or_else(|failure| panic!("{expected}: {}", unread(&failure.to_string())))
    }

    /// **A case here that fails echoes neither bound's phrase.**
    ///
    /// CI runs this module through `.github/scripts/flake-tripwire.sh`, which
    /// reads a line carrying a bound's phrase as a wait that breached that
    /// bound: a probe-bound breach as a runner that starved a probe, whose
    /// disposition is a deliberate rerun. Every failure a case here renders is
    /// one it made on purpose, so a case that echoed that rendering into its
    /// own failure message would have a deterministic regression in this module
    /// filed as a starved runner.
    #[test]
    fn wait_until_observes_immediate_converging_last_gap_and_fixed_interval() {
        assert_eq!(
            met(
                wait_until("a settled state", budget(), || Observed::Met("ready")),
                "immediate condition",
            ),
            "ready"
        );

        let mut looks = 0;
        let value = met(
            wait_until("a converging state", budget(), || {
                looks += 1;
                if looks < 3 {
                    Observed::pending(format!("{looks} of 3 looks"))
                } else {
                    Observed::Met(looks)
                }
            }),
            "converging condition",
        );
        assert_eq!(value, 3);

        // A condition turning true in the last gap is observed at the bound.
        let work = Duration::from_millis(40);
        let started = Instant::now();
        assert_eq!(
            met(
                wait_until("last gap", Budget::new(work, PROBE), || {
                    if started.elapsed() >= work {
                        Observed::Met("settled")
                    } else {
                        Observed::pending("waiting")
                    }
                }),
                "last gap look",
            ),
            "settled"
        );

        // Fixed interval clamps to remaining work bound and rejects zero interval.
        let started = Instant::now();
        let mut probes = 0;
        assert_eq!(
            met(
                wait_until_with_interval("final look", budget(), Duration::from_secs(60), || {
                    probes += 1;
                    if probes == 2 {
                        Observed::Met("clamped")
                    } else {
                        Observed::pending("warming")
                    }
                }),
                "clamped interval",
            ),
            "clamped"
        );
        assert!(started.elapsed() < PROBE);

        assert!(
            std::panic::catch_unwind(|| {
                let _ = wait_until_with_interval("zero", budget(), Duration::ZERO, || {
                    Observed::<()>::pending("warming")
                });
            })
            .is_err()
        );
    }

    #[test]
    fn wait_until_failure_reports_bound_last_state_unreported_and_tripwire_phrases() {
        let mut looks = 0;
        let failure = wait_until("the dirty set to hold every changed path", budget(), || {
            looks += 1;
            Observed::<()>::pending(format!("3 of 5 paths present ({looks})"))
        })
        .expect_err("never true");

        assert_eq!(failure.kind, FailureKind::Elapsed);
        assert_eq!(failure.budget.work(), WORK);
        assert!(failure.elapsed >= WORK);
        assert!(failure.probes > 1);
        assert_eq!(
            failure.last_state,
            format!("3 of 5 paths present ({looks})")
        );
        let rendered = failure.to_string();
        assert_eq!(format!("{failure:?}"), rendered);
        for expected in [
            "the dirty set to hold every changed path",
            &format!("{WORK:?}"),
            "3 of 5 paths present",
            BOUND_PHRASES[1],
        ] {
            assert!(rendered.contains(expected), "{}", unread(&rendered));
        }
        assert!(BOUND_PHRASES.iter().all(|p| !unread(&rendered).contains(p)));

        // Zero work bound still evaluates once; empty pending text becomes UNREPORTED_STATE.
        let mut zero_looks = 0;
        let zero = wait_until("empty state", Budget::new(Duration::ZERO, PROBE), || {
            zero_looks += 1;
            Observed::<()>::pending("")
        })
        .expect_err("zero work");
        assert_eq!(zero_looks, 1);
        assert_eq!(zero.probes, 1);
        assert_eq!(zero.last_state, UNREPORTED_STATE);
        assert!(zero.to_string().ends_with(UNREPORTED_STATE));
    }

    #[test]
    fn probe_bound_diagnoses_slow_probes_and_honors_met_observations() {
        let probe_bound = Duration::from_millis(5);
        let slow = Duration::from_millis(40);
        let failure = wait_until(
            "a state read through a slow probe",
            Budget::new(Duration::from_secs(30), probe_bound),
            || {
                std::thread::sleep(slow);
                Observed::<()>::pending("read one row")
            },
        )
        .expect_err("slow probe");

        let FailureKind::ProbeOverran { took } = failure.kind else {
            panic!("wrong failure kind: {}", unread(&failure.to_string()));
        };
        assert!(took >= slow);
        assert_eq!(failure.budget.probe(), probe_bound);
        assert_eq!(failure.last_state, "read one row");
        assert!(failure.to_string().contains(BOUND_PHRASES[0]));

        // A probe that observes Met is honored even if it outlives work or probe bounds.
        assert_eq!(
            met(
                wait_until(
                    "outlives work",
                    Budget::new(Duration::from_millis(1), Duration::from_secs(30)),
                    || {
                        std::thread::sleep(Duration::from_millis(20));
                        Observed::Met("settled")
                    },
                ),
                "met past work bound",
            ),
            "settled"
        );
        assert_eq!(
            met(
                wait_until(
                    "outlives probe",
                    Budget::new(Duration::from_secs(30), probe_bound),
                    || {
                        std::thread::sleep(slow);
                        Observed::Met("settled")
                    },
                ),
                "met past probe bound",
            ),
            "settled"
        );
    }

    #[test]
    fn budget_dominating_and_convergence_scale_and_saturate() {
        let outer = Budget::new(Duration::from_secs(10), Duration::from_millis(250));
        for bracketed in [0u32, 1, 2, 7] {
            let held_open = outer.dominating(bracketed);
            assert!(held_open.work() > outer.work() * bracketed);
            assert_eq!(held_open.probe(), outer.probe());
        }
        assert!(
            Budget::new(Duration::from_secs(3_600), Duration::from_millis(250))
                .dominating(u32::MAX)
                .work()
                > Duration::from_secs(3_600)
        );

        let settling = Convergence::new(
            Duration::from_secs(2),
            Duration::from_millis(20),
            Duration::from_millis(200),
        );
        assert_eq!(settling.budget_for(0).work(), Duration::from_secs(2));
        assert_eq!(settling.budget_for(100).work(), Duration::from_secs(4));
        assert_eq!(settling.budget_for(1_000).probe(), settling.probe());

        let wide = Convergence::new(
            Duration::from_secs(1),
            Duration::from_secs(3_600),
            Duration::from_millis(100),
        );
        assert!(wide.budget_for(usize::MAX).work() > wide.budget_for(1_000).work());
        #[cfg(target_pointer_width = "64")]
        assert!(wide.budget_for(1usize << 32).work() > wide.floor());
    }

    struct DrivenBatch(Vec<&'static str>);

    #[derive(Default)]
    struct DrivenBatches {
        queue: VecDeque<DrivenBatch>,
        tree: BTreeSet<&'static str>,
        stored: BTreeSet<&'static str>,
    }

    impl DrivenBatches {
        fn take(&mut self, absorbed: &mut Absorbed) -> Option<DrivenBatch> {
            let batch = self.queue.pop_front()?;
            for path in &batch.0 {
                absorbed.note(*path);
            }
            Some(batch)
        }

        fn apply(&mut self, batch: DrivenBatch) {
            for path in batch.0 {
                if self.tree.contains(path) {
                    self.stored.insert(path);
                } else {
                    self.stored.remove(path);
                }
            }
        }
    }

    fn absorbing_budget() -> Budget {
        Budget::new(Duration::from_secs(5), PROBE)
    }

    #[test]
    fn absorb_until_handles_split_renames_already_met_and_report_facts() {
        let mut facts = Absorbed::default();
        facts.note("root notes/today.md");
        assert!(facts.saw_any(|f| f.strip_prefix("root ") == Some("notes/today.md")));
        assert!(!facts.saw_any(|f| f.strip_prefix("root ") == Some("notes")));

        // Split rename converges in either arrival order.
        for order in [
            ["renamed/b.md", "source/b.md"],
            ["source/b.md", "renamed/b.md"],
        ] {
            let mut driven = DrivenBatches {
                queue: order.iter().map(|r| DrivenBatch(vec![r])).collect(),
                tree: ["renamed/b.md"].into_iter().collect(),
                stored: ["source/b.md"].into_iter().collect(),
            };
            absorb_until(
                "split rename",
                absorbing_budget(),
                &mut driven,
                DrivenBatches::take,
                DrivenBatches::apply,
                |d, _| {
                    if !d.stored.contains("source/b.md") && d.stored.contains("renamed/b.md") {
                        Observed::Met(())
                    } else {
                        Observed::pending(format!("stored: {:?}", d.stored))
                    }
                },
            );
            assert!(driven.queue.is_empty());
        }

        // An outcome that already holds consumes no queued report.
        let mut already = DrivenBatches {
            queue: [DrivenBatch(vec!["later.md"])].into_iter().collect(),
            tree: ["later.md"].into_iter().collect(),
            stored: ["already.md"].into_iter().collect(),
        };
        absorb_until(
            "already met",
            absorbing_budget(),
            &mut already,
            DrivenBatches::take,
            DrivenBatches::apply,
            |d, _| {
                if d.stored.contains("already.md") {
                    Observed::Met(())
                } else {
                    Observed::pending("missing")
                }
            },
        );
        assert_eq!(already.queue.len(), 1);

        // Condition can inspect absorbed batch count and facts.
        let mut counted = DrivenBatches {
            queue: [DrivenBatch(vec!["a.md"]), DrivenBatch(vec!["b.md"])]
                .into_iter()
                .collect(),
            tree: ["a.md", "b.md"].into_iter().collect(),
            stored: BTreeSet::new(),
        };
        absorb_until(
            "two reports",
            absorbing_budget(),
            &mut counted,
            DrivenBatches::take,
            DrivenBatches::apply,
            |_, absorbed| {
                if absorbed.batches() == 2 && absorbed.saw("b.md") {
                    Observed::Met(())
                } else {
                    Observed::pending(absorbed.to_string())
                }
            },
        );
        assert_eq!(counted.stored, ["a.md", "b.md"].into_iter().collect());
    }

    #[test]
    #[should_panic(expected = "carrying {\"a.md\"}")]
    fn an_absorption_that_expires_names_the_reports_it_took() {
        let mut driven = DrivenBatches {
            queue: [DrivenBatch(vec!["a.md"])].into_iter().collect(),
            tree: ["a.md"].into_iter().collect(),
            stored: BTreeSet::new(),
        };
        absorb_until(
            "an outcome no report carries",
            Budget::new(WORK, PROBE),
            &mut driven,
            DrivenBatches::take,
            DrivenBatches::apply,
            |driven, _| {
                if driven.stored.contains("never.md") {
                    Observed::Met(())
                } else {
                    Observed::pending("never.md is not stored")
                }
            },
        );
    }
}
