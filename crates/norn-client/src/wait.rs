//! The clocks one service interaction keeps (Q24, Q34), as pure functions of
//! the instants they are handed, so every threshold is tested on both sides
//! without waiting for it.
//!
//! - **[`Budget`]** is an explicit `--timeout`: one hard deadline over the
//!   whole interaction — launch, every connect-and-verify, progress checks
//!   and permitted retries. Time spent awaiting a person's reply is excluded
//!   ([`Budget::exclude`]). No attempt outlives what remains of it.
//! - **[`Progress`]** is the stall interval: a request that shows no
//!   measurable progress for [`Pace::stall`] is given up on. Only a reading
//!   of the request's own vault that advances over the highest reading held
//!   ([`NotReady::advances_over`]) resets it: a heartbeat, a repeated reading,
//!   a changed estimate, an older reading arriving late and a restarted run
//!   do not. The first reading, and the first of a restarted run, only
//!   establish the mark later readings are compared with.
//! - **[`Probes`]** schedule those readings: the first [`Pace::probe_after`]
//!   into a pending request, then one per [`Pace::probe_every`], one at a
//!   time, so a fast answer costs no probe at all.

use std::time::{Duration, Instant};

use norn_wire::NotReady;

/// The bounds one interaction keeps: the channel's defaults, and the same
/// shape scaled down in this crate's cases, as `norn-serve`'s start pace is.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Pace {
    /// One connect plus its hello's verification.
    pub(crate) verify: Duration,
    /// Between dials while a launched host starts or a draining one stops.
    pub(crate) poll: Duration,
    /// From the first launch to a verified host, however many launch races
    /// are lost: the host's held-lock wait cap, its start bound and a final
    /// verified dial. Never renewed.
    pub(crate) launch: Duration,
    /// From first meeting a draining host to giving up on its exit: the
    /// channel's release bound, within which every stopping host frees it.
    pub(crate) release: Duration,
    /// Time without measurable progress before a pending request is given up.
    pub(crate) stall: Duration,
    /// How long a request is pending before its first progress check.
    pub(crate) probe_after: Duration,
    /// Between the starts of two progress checks.
    pub(crate) probe_every: Duration,
}

/// `norn-serve`'s takeover cap: the longest a launched start waits on a held
/// channel lock. A channel constant there; restated here because the client
/// has no edge to the serving crate.
const HOST_TAKEOVER_CAP: Duration = Duration::from_secs(80);
/// `norn-serve`'s start bound: lock taken to listening.
const HOST_START_BOUND: Duration = Duration::from_secs(10);
/// `norn-serve`'s release bound: listener closed to the lock freed.
const HOST_RELEASE_BOUND: Duration = Duration::from_secs(40);

impl Pace {
    /// The defaults every invocation keeps (Q34).
    pub(crate) const CHANNEL: Pace = Pace {
        verify: Duration::from_secs(1),
        poll: Duration::from_millis(50),
        launch: Duration::from_secs(HOST_TAKEOVER_CAP.as_secs() + HOST_START_BOUND.as_secs() + 1),
        release: HOST_RELEASE_BOUND,
        stall: Duration::from_secs(60),
        probe_after: Duration::from_secs(2),
        probe_every: Duration::from_secs(1),
    };
}

/// An explicit `--timeout`'s hard deadline, or none.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Budget {
    deadline: Option<Instant>,
}

impl Budget {
    /// A budget of `timeout` from `began`; `None` is no hard deadline.
    pub(crate) fn new(began: Instant, timeout: Option<Duration>) -> Self {
        Budget {
            deadline: timeout.map(|timeout| began + timeout),
        }
    }

    /// The hard deadline, if any.
    #[cfg(test)]
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// Whether the deadline has passed at `now`.
    pub(crate) fn expired(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|deadline| now >= deadline)
    }

    /// How long an attempt allowed `limit` may take at `now`: `limit`, or what
    /// remains of the budget if that is less; `None` once nothing remains.
    pub(crate) fn bound(&self, now: Instant, limit: Duration) -> Option<Duration> {
        match self.deadline {
            None => Some(limit),
            Some(deadline) if now >= deadline => None,
            Some(deadline) => Some(limit.min(deadline - now)),
        }
    }

    /// `at`, or the hard deadline if it comes first.
    pub(crate) fn cap(&self, at: Instant) -> Instant {
        self.deadline.map_or(at, |deadline| at.min(deadline))
    }

    /// Give back the time between `began` and `ended` spent awaiting a
    /// person's reply, which the budget does not count.
    ///
    /// **A dormant carrier.** The plan workflow's confirmation prompt
    /// (NORN-597) is the consuming layer: no command here asks a question
    /// yet, so nothing on the current call graph reaches it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn exclude(&mut self, began: Instant, ended: Instant) {
        if let Some(deadline) = self.deadline.as_mut() {
            *deadline += ended.saturating_duration_since(began);
        }
    }
}

/// The progress one request has shown, across its permitted retries.
#[derive(Debug)]
pub(crate) struct Progress {
    high_water: Option<NotReady>,
    last_advance: Instant,
    advanced_this_attempt: bool,
}

impl Progress {
    /// A request first sent at `sent`: its stall interval runs from there.
    pub(crate) fn new(sent: Instant) -> Self {
        Progress {
            high_water: None,
            last_advance: sent,
            advanced_this_attempt: false,
        }
    }

    /// The highest reading held, for a report of what is known.
    pub(crate) fn last_reading(&self) -> Option<&NotReady> {
        self.high_water.as_ref()
    }

    /// Take in `reading`, made at `at`. True when it is forward progress,
    /// which resets the stall interval; a baseline, a repeat, a changed
    /// estimate, a stale or teardown reading, and a restart are not.
    pub(crate) fn observe(&mut self, reading: &NotReady, at: Instant) -> bool {
        let Some(run) = run_of(reading) else {
            return false;
        };
        let Some(held) = &self.high_water else {
            self.high_water = Some(reading.clone());
            return false;
        };
        if reading.advances_over(held) {
            self.high_water = Some(reading.clone());
            self.last_advance = at;
            self.advanced_this_attempt = true;
            return true;
        }
        // Runs are opaque. Only one probe is outstanding, so a different
        // run from a probe establishes a fresh baseline even after restart.
        if run_of(held) != Some(run) {
            self.high_water = Some(reading.clone());
            self.advanced_this_attempt = false;
        }
        false
    }

    /// The primary reply can predate a probe. Only a refusal in the
    /// observed run can use that run's progress to justify a retry.
    pub(crate) fn accepts_refusal(&mut self, reading: &NotReady, at: Instant) -> bool {
        let Some(run) = run_of(reading) else {
            return false;
        };
        if let Some(held) = self.high_water.as_ref()
            && run_of(held) != Some(run)
        {
            return false;
        }
        self.observe(reading, at);
        true
    }

    /// When the request stalls, `stall` past its last advance.
    pub(crate) fn stalls_at(&self, stall: Duration) -> Instant {
        self.last_advance + stall
    }

    /// A fresh attempt begins: progress seen before it does not license
    /// another retry after it.
    pub(crate) fn begin_attempt(&mut self) {
        self.advanced_this_attempt = false;
    }

    /// The replacement host sets its own baseline. Connecting to it earns
    /// no extra time on the original stall clock.
    pub(crate) fn change_host(&mut self) {
        self.high_water = None;
        self.advanced_this_attempt = false;
    }

    /// Whether a `Warming` refusal at `now` may be sent again: only with
    /// progress during the attempt it refused, and inside the stall interval.
    pub(crate) fn may_retry(&self, now: Instant, stall: Duration) -> bool {
        self.advanced_this_attempt && now < self.stalls_at(stall)
    }
}

fn run_of(reading: &NotReady) -> Option<u64> {
    match reading {
        NotReady::Warming { run, phase, .. }
            if *phase != norn_wire::WarmingPhase::ReleasingCoverage =>
        {
            Some(*run)
        }
        _ => None,
    }
}

/// When the next progress check of a pending request is due.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Probes {
    due: Instant,
    every: Duration,
}

impl Probes {
    /// Checks of a request first sent at `sent`.
    pub(crate) fn new(sent: Instant, pace: &Pace) -> Self {
        Probes {
            due: sent + pace.probe_after,
            every: pace.probe_every,
        }
    }

    pub(crate) fn due(&self) -> Instant {
        self.due
    }

    /// A check started at `at`: the next is due one interval after it.
    pub(crate) fn started(&mut self, at: Instant) {
        self.due = at + self.every;
    }

    /// A check finished at `at`: one that overran its interval is followed
    /// by the next at once, never by two.
    pub(crate) fn finished(&mut self, at: Instant) {
        self.due = self.due.max(at);
    }
}

#[cfg(test)]
mod tests {
    use norn_wire::{BuildStep, WarmingPhase};

    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn building(run: u64, step: BuildStep, done: u64, total: Option<u64>) -> NotReady {
        NotReady::warming(WarmingPhase::Healing, run, Some(step), done, total)
    }

    fn healing(run: u64, done: u64) -> NotReady {
        NotReady::warming(WarmingPhase::Healing, run, None, done, None)
    }

    #[test]
    fn the_channel_defaults_are_the_q34_numbers() {
        let pace = Pace::CHANNEL;
        assert_eq!(pace.verify, Duration::from_secs(1));
        assert_eq!(pace.stall, Duration::from_secs(60));
        assert_eq!(pace.probe_after, Duration::from_secs(2));
        assert_eq!(pace.probe_every, Duration::from_secs(1));
        // The lock-wait cap, the start bound and one final verified dial.
        assert_eq!(pace.launch, Duration::from_secs(91));
    }

    /// Both sides of the hard deadline, and an attempt never outliving it.
    #[test]
    fn a_timeout_caps_every_attempt_and_ends_at_its_deadline() {
        let t0 = Instant::now();
        let budget = Budget::new(t0, Some(Duration::from_millis(2500)));
        assert_eq!(
            budget.bound(t0, Duration::from_secs(1)),
            Some(Duration::from_secs(1))
        );
        let late = t0 + Duration::from_millis(2200);
        assert_eq!(budget.bound(late, Duration::from_secs(1)), Some(300 * MS));
        let edge = t0 + Duration::from_millis(2500);
        assert!(!budget.expired(edge - MS));
        assert!(budget.expired(edge));
        assert_eq!(budget.bound(edge - MS, Duration::from_secs(1)), Some(MS));
        assert_eq!(budget.bound(edge, Duration::from_secs(1)), None);
        assert_eq!(budget.cap(t0 + Duration::from_secs(9)), edge);
        assert_eq!(budget.cap(t0 + MS), t0 + MS);

        let unbounded = Budget::new(t0, None);
        assert_eq!(
            unbounded.bound(t0 + Duration::from_secs(3600), Duration::from_secs(1)),
            Some(Duration::from_secs(1))
        );
        assert!(!unbounded.expired(t0 + Duration::from_secs(3600)));
    }

    /// Time awaiting a person's reply moves the deadline by exactly that much.
    #[test]
    fn time_on_a_prompt_is_not_counted() {
        let t0 = Instant::now();
        let mut budget = Budget::new(t0, Some(Duration::from_secs(2)));
        let asked = t0 + Duration::from_secs(1);
        let answered = asked + Duration::from_secs(30);
        budget.exclude(asked, answered);
        assert!(!budget.expired(answered + Duration::from_millis(999)));
        assert!(budget.expired(answered + Duration::from_secs(1)));
        let mut none = Budget::new(t0, None);
        none.exclude(asked, answered);
        assert_eq!(none.deadline(), None);
    }

    /// The stall interval on both sides, reset only by an advance.
    #[test]
    fn only_an_advance_resets_the_stall_interval() {
        let t0 = Instant::now();
        let stall = Duration::from_secs(60);
        let mut progress = Progress::new(t0);
        assert_eq!(progress.stalls_at(stall), t0 + stall);
        // The first reading is a baseline, not progress.
        assert!(!progress.observe(
            &building(1, BuildStep::Content, 10, Some(100)),
            t0 + 2 * stall / 60
        ));
        assert_eq!(progress.stalls_at(stall), t0 + stall);
        // A repeat and a changed estimate are not progress.
        assert!(!progress.observe(&building(1, BuildStep::Content, 10, Some(100)), t0 + 3 * MS));
        assert!(!progress.observe(&building(1, BuildStep::Content, 10, Some(900)), t0 + 4 * MS));
        let advanced_at = t0 + Duration::from_secs(5);
        assert!(progress.observe(&building(1, BuildStep::Content, 11, Some(900)), advanced_at));
        assert_eq!(progress.stalls_at(stall), advanced_at + stall);
        // A later step is progress whatever its count.
        assert!(progress.observe(
            &building(1, BuildStep::Structure, 0, None),
            advanced_at + MS
        ));
        assert!(progress.may_retry(advanced_at + stall - MS, stall));
        assert!(!progress.may_retry(advanced_at + MS + stall, stall));
    }

    /// A restart rebaselines without counting, a stale reading of the earlier
    /// run arriving late is ignored, and the teardown phase or an unattached
    /// entry is never a reading at all.
    #[test]
    fn restarts_stale_readings_and_teardown_buy_nothing() {
        let t0 = Instant::now();
        let mut progress = Progress::new(t0);
        assert!(!progress.observe(&NotReady::unattached(), t0));
        assert!(!progress.observe(
            &NotReady::warming(WarmingPhase::ReleasingCoverage, 7, None, 0, None),
            t0
        ));
        assert!(progress.last_reading().is_none());
        assert!(!progress.observe(&healing(3, 50), t0));
        assert!(!progress.observe(&healing(4, 1), t0 + MS));
        assert_eq!(progress.last_reading(), Some(&healing(4, 1)));
        assert!(!progress.accepts_refusal(&healing(3, 90), t0 + 2 * MS));
        assert_eq!(progress.last_reading(), Some(&healing(4, 1)));
        assert!(progress.observe(&healing(4, 2), t0 + 3 * MS));
        assert!(!progress.observe(&healing(1, 2), t0 + 4 * MS));
        assert!(!progress.may_retry(t0 + 4 * MS, Duration::from_secs(60)));
        assert!(progress.observe(&healing(1, 3), t0 + 5 * MS));
        // The stall interval still runs from the request, not the restart.
        let mut stalled = Progress::new(t0);
        stalled.observe(&healing(3, 50), t0);
        stalled.observe(&healing(4, 1), t0 + Duration::from_secs(59));
        assert_eq!(
            stalled.stalls_at(Duration::from_secs(60)),
            t0 + Duration::from_secs(60)
        );
    }

    /// A retry is licensed only by progress during the attempt it follows.
    #[test]
    fn a_warming_retry_needs_progress_in_its_own_attempt() {
        let t0 = Instant::now();
        let stall = Duration::from_secs(60);
        let mut progress = Progress::new(t0);
        progress.begin_attempt();
        progress.observe(&healing(1, 1), t0);
        assert!(!progress.may_retry(t0 + MS, stall));
        progress.observe(&healing(1, 2), t0 + MS);
        assert!(progress.may_retry(t0 + 2 * MS, stall));
        progress.begin_attempt();
        assert!(!progress.may_retry(t0 + 3 * MS, stall));
    }

    /// The first check 2 s into a pending request, then one a second, never
    /// two at once and never a burst after an overrun.
    #[test]
    fn checks_start_after_their_delay_and_keep_their_interval() {
        let t0 = Instant::now();
        let pace = Pace::CHANNEL;
        let mut probes = Probes::new(t0, &pace);
        assert_eq!(probes.due(), t0 + Duration::from_secs(2));
        let first = t0 + Duration::from_secs(2);
        probes.started(first);
        probes.finished(first + 100 * MS);
        assert_eq!(probes.due(), first + Duration::from_secs(1));
        let second = probes.due();
        probes.started(second);
        let overran = second + Duration::from_millis(2500);
        probes.finished(overran);
        assert_eq!(probes.due(), overran);
    }
}
