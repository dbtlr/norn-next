//! Bounded, process-wide timing aggregates for a manually armed harness.
//!
//! The caller supplies the label vocabulary. Spans are inclusive: nested or
//! concurrent labels overlap, so summing their durations does not give elapsed
//! wall time. Only completed spans contribute calls, total time, and peak time;
//! a report names unknown labels and unfinished spans as counts instead of
//! losing that evidence. The entire module is gated by `induced-failure`.
//!
//! Span admission uses a shared read lock (never mutating or serializing
//! concurrent callers) and a binary search over the session's label table;
//! span completion updates per-label atomic accumulators without taking any
//! lock. The disarmed path performs a single atomic load and reads no clock.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, RwLock};
use std::time::Instant;

/// The fixed upper bound on aggregate entries in one recording.
pub const MAX_LABELS: usize = 192;

static ACTIVE_GENERATION: AtomicU64 = AtomicU64::new(0);
static STATE: RwLock<Lifecycle> = RwLock::new(Lifecycle {
    generation: 0,
    active: None,
});

struct Lifecycle {
    generation: u64,
    active: Option<Arc<ActiveSession>>,
}

struct Slot {
    calls: AtomicU64,
    elapsed_ns: AtomicU64,
    max_ns: AtomicU64,
}

impl Slot {
    fn new() -> Self {
        Self {
            calls: AtomicU64::new(0),
            elapsed_ns: AtomicU64::new(0),
            max_ns: AtomicU64::new(0),
        }
    }
}

struct ActiveSession {
    /// Original label order supplied to [`start`] or [`start_filtering`].
    labels: Vec<&'static str>,
    /// `(label, original_index)` sorted by label for O(log N) lookup.
    sorted_index: Vec<(&'static str, usize)>,
    slots: Vec<Slot>,
    ignore_unknown: bool,
    unknown_labels: AtomicU64,
    unfinished: AtomicU64,
    /// Set by [`Recording::finish`] or [`Recording::drop`] to stop late drops
    /// from mutating counters.
    closed: AtomicBool,
    /// Number of threads currently inside [`Span::drop`]'s counter update path.
    /// Combined with `closed` via SeqCst Dekker ordering so [`Recording::finish`]
    /// observes a quiescent snapshot without taking locks in [`Span::drop`] on
    /// the hot path.
    droppers: AtomicUsize,
    /// Blocks [`Recording::finish`] without spinning if a span dropper is
    /// preempted while `closed` is set; touched in [`Span::drop`] only when
    /// the last dropper exits after closure.
    quiesce_lock: Mutex<()>,
    quiesce_cv: Condvar,
}

/// Owns the active recording. Dropping it discards the report and disarms timing.
#[derive(Debug)]
#[must_use = "keep the recording guard until the measured work has finished"]
pub struct Recording {
    finished: bool,
}

/// A recording was refused without changing the active session.
#[derive(Debug, Eq, PartialEq)]
pub enum StartError {
    AlreadyRecording,
    DuplicateLabel(&'static str),
    TooManyLabels,
    GenerationExhausted,
}

impl fmt::Display for StartError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyRecording => formatter.write_str("a timing recording is already active"),
            Self::DuplicateLabel(label) => write!(formatter, "duplicate timing label: {label}"),
            Self::TooManyLabels => write!(
                formatter,
                "a timing recording admits at most {MAX_LABELS} labels"
            ),
            Self::GenerationExhausted => {
                formatter.write_str("timing recording generations are exhausted")
            }
        }
    }
}

impl std::error::Error for StartError {}

/// Completed spans for one label, including time spent inside nested spans.
#[derive(Debug)]
pub struct Entry {
    pub label: &'static str,
    pub calls: u64,
    pub elapsed_ns: u128,
    pub max_ns: u64,
}

/// One stopped session, in the label order supplied to [`start`].
#[derive(Debug)]
pub struct Report {
    /// Includes unused labels, with zero calls and time.
    pub entries: Vec<Entry>,
    /// Calls to [`span`] with a label absent from the active recording
    /// (always zero for [`start_filtering`] recordings).
    pub unknown_labels: u64,
    /// Admitted spans still open at [`Recording::finish`]. Their time and calls
    /// are excluded, and their later drops cannot change another recording.
    pub unfinished_spans: u64,
}

/// Records one admitted span when dropped, including during unwinding.
#[must_use = "keep the span guard alive for the operation being timed"]
pub struct Span {
    session: Arc<ActiveSession>,
    index: usize,
    started: Instant,
}

/// Arm one process-wide recording for at most [`MAX_LABELS`] distinct labels.
/// Any span whose label is absent from `labels` increments `unknown_labels`.
/// A caller must run in an isolated process or serialize competing recordings.
pub fn start(labels: &[&'static str]) -> Result<Recording, StartError> {
    start_with(labels, false)
}

/// Arm one process-wide recording for a subset of labels, silently ignoring
/// spans whose label is not in `labels` (leaving `unknown_labels` at zero).
///
/// Useful when focusing a recording on one subsystem (for example startup or
/// warm operations) while spans from other subsystems remain active in the
/// binary.
pub fn start_filtering(labels: &[&'static str]) -> Result<Recording, StartError> {
    start_with(labels, true)
}

fn start_with(labels: &[&'static str], ignore_unknown: bool) -> Result<Recording, StartError> {
    if labels.len() > MAX_LABELS {
        return Err(StartError::TooManyLabels);
    }
    let mut sorted_index: Vec<(&'static str, usize)> = labels
        .iter()
        .enumerate()
        .map(|(index, &label)| (label, index))
        .collect();
    sorted_index.sort_unstable_by_key(|&(label, _)| label);
    for pair in sorted_index.windows(2) {
        if pair[0].0 == pair[1].0 {
            return Err(StartError::DuplicateLabel(pair[0].0));
        }
    }
    let mut state = STATE.write().unwrap_or_else(PoisonError::into_inner);
    if state.active.is_some() {
        return Err(StartError::AlreadyRecording);
    }
    let generation = state
        .generation
        .checked_add(1)
        .ok_or(StartError::GenerationExhausted)?;
    state.generation = generation;
    let slots = (0..labels.len()).map(|_| Slot::new()).collect();
    state.active = Some(Arc::new(ActiveSession {
        labels: labels.to_vec(),
        sorted_index,
        slots,
        ignore_unknown,
        unknown_labels: AtomicU64::new(0),
        unfinished: AtomicU64::new(0),
        closed: AtomicBool::new(false),
        droppers: AtomicUsize::new(0),
        quiesce_lock: Mutex::new(()),
        quiesce_cv: Condvar::new(),
    }));
    ACTIVE_GENERATION.store(generation, Ordering::Release);
    Ok(Recording { finished: false })
}

/// Time a label in the active session, or return `None` while disarmed or for
/// an unknown label. The disarmed path reads no clock and takes no lock.
pub fn span(label: &'static str) -> Option<Span> {
    let observed = ACTIVE_GENERATION.load(Ordering::Acquire);
    if observed == 0 {
        return None;
    }
    let state = STATE.read().unwrap_or_else(PoisonError::into_inner);
    if state.generation != observed {
        return None;
    }
    let session = state.active.as_ref()?;
    let Ok(position) = session
        .sorted_index
        .binary_search_by_key(&label, |&(candidate, _)| candidate)
    else {
        if !session.ignore_unknown {
            session.unknown_labels.fetch_add(1, Ordering::Relaxed);
        }
        return None;
    };
    let index = session.sorted_index[position].1;
    session.unfinished.fetch_add(1, Ordering::Relaxed);
    let session = Arc::clone(session);
    drop(state);
    Some(Span {
        session,
        index,
        started: Instant::now(),
    })
}

impl Drop for Span {
    fn drop(&mut self) {
        let elapsed = u64::try_from(self.started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.session.droppers.fetch_add(1, Ordering::SeqCst);
        if !self.session.closed.load(Ordering::SeqCst) {
            let slot = &self.session.slots[self.index];
            slot.calls.fetch_add(1, Ordering::Relaxed);
            // u64 nanoseconds holds >584 years of aggregate span duration.
            slot.elapsed_ns.fetch_add(elapsed, Ordering::Relaxed);
            slot.max_ns.fetch_max(elapsed, Ordering::Relaxed);
            self.session.unfinished.fetch_sub(1, Ordering::Relaxed);
        }
        let prev = self.session.droppers.fetch_sub(1, Ordering::SeqCst);
        if prev == 1 && self.session.closed.load(Ordering::SeqCst) {
            let _guard = self
                .session
                .quiesce_lock
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            self.session.quiesce_cv.notify_one();
        }
    }
}

impl Recording {
    /// Stop admitting spans and return completed aggregates and anomaly counts.
    /// Work must have quiesced before this call for `unfinished_spans` to be zero.
    pub fn finish(mut self) -> Report {
        let session = {
            let mut state = STATE.write().unwrap_or_else(PoisonError::into_inner);
            ACTIVE_GENERATION.store(0, Ordering::Release);
            self.finished = true;
            state
                .active
                .take()
                .expect("the recording guard owns the active session")
        };
        session.closed.store(true, Ordering::SeqCst);
        // SeqCst pairs with Span::drop's SeqCst fetch_add, closed load, and
        // fetch_sub (Dekker ordering) so any in-flight dropper observes
        // closed == true and signals quiesce_cv once droppers reaches zero.
        if session.droppers.load(Ordering::SeqCst) != 0 {
            let guard = session
                .quiesce_lock
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let _guard = session
                .quiesce_cv
                .wait_while(guard, |_| session.droppers.load(Ordering::SeqCst) != 0)
                .unwrap_or_else(PoisonError::into_inner);
        }
        let entries = session
            .labels
            .iter()
            .zip(&session.slots)
            .map(|(&label, slot)| Entry {
                label,
                calls: slot.calls.load(Ordering::Relaxed),
                elapsed_ns: u128::from(slot.elapsed_ns.load(Ordering::Relaxed)),
                max_ns: slot.max_ns.load(Ordering::Relaxed),
            })
            .collect();
        Report {
            entries,
            unknown_labels: session.unknown_labels.load(Ordering::Relaxed),
            unfinished_spans: session.unfinished.load(Ordering::Relaxed),
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if !self.finished {
            let session = {
                let mut state = STATE.write().unwrap_or_else(PoisonError::into_inner);
                ACTIVE_GENERATION.store(0, Ordering::Release);
                state.active.take()
            };
            if let Some(session) = session {
                session.closed.store(true, Ordering::SeqCst);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    static TEST_SESSION: Mutex<()> = Mutex::new(());

    #[test]
    fn no_recording_means_no_span() {
        let _serial = TEST_SESSION.lock().unwrap();
        assert!(span("idle").is_none());
    }

    #[test]
    fn nested_spans_report_inclusive_time_max_and_aggregate_calls() {
        let _serial = TEST_SESSION.lock().unwrap();
        let recording = start(&["outer", "inner", "untouched"]).unwrap();
        {
            let _outer = span("outer").unwrap();
            drop(span("inner").unwrap());
            drop(span("inner").unwrap());
        }
        let report = recording.finish();
        assert_eq!(
            report
                .entries
                .iter()
                .map(|entry| (entry.label, entry.calls))
                .collect::<Vec<_>>(),
            [("outer", 1), ("inner", 2), ("untouched", 0)],
        );
        assert!(report.entries[0].elapsed_ns >= report.entries[1].elapsed_ns);
        assert!(u128::from(report.entries[0].max_ns) == report.entries[0].elapsed_ns);
        assert!(u128::from(report.entries[1].max_ns) <= report.entries[1].elapsed_ns);
        assert_eq!(report.entries[2].elapsed_ns, 0);
        assert_eq!(report.entries[2].max_ns, 0);
        assert_eq!(report.unknown_labels, 0);
        assert_eq!(report.unfinished_spans, 0);
        assert!(span("outer").is_none());
    }

    #[test]
    fn errors_and_unwinds_complete_spans() {
        fn returns_error() -> Result<(), ()> {
            let _span = span("error").unwrap();
            Err(())
        }

        let _serial = TEST_SESSION.lock().unwrap();
        let recording = start(&["error", "unwind"]).unwrap();
        assert_eq!(returns_error(), Err(()));
        assert!(
            std::panic::catch_unwind(|| {
                let _span = span("unwind").unwrap();
                panic!("an operation unwound");
            })
            .is_err()
        );
        let report = recording.finish();
        assert_eq!(
            report
                .entries
                .iter()
                .map(|entry| entry.calls)
                .collect::<Vec<_>>(),
            [1, 1]
        );
        assert_eq!(report.unfinished_spans, 0);
    }

    #[test]
    fn dropping_or_unwinding_a_recording_releases_the_session() {
        let _serial = TEST_SESSION.lock().unwrap();
        drop(start(&["abandoned"]).unwrap());
        assert!(span("abandoned").is_none());
        assert!(
            std::panic::catch_unwind(|| {
                let _recording = start(&["unwind"]).unwrap();
                let _span = span("unwind").unwrap();
                panic!("the recording unwound");
            })
            .is_err()
        );
        let recording = start(&["next"]).unwrap();
        drop(span("next").unwrap());
        assert_eq!(recording.finish().entries[0].calls, 1);
    }

    #[test]
    fn duplicate_or_excess_labels_are_refused_before_recording() {
        let _serial = TEST_SESSION.lock().unwrap();
        assert_eq!(
            start(&["duplicate", "duplicate"]).unwrap_err(),
            StartError::DuplicateLabel("duplicate")
        );
        assert_eq!(
            start(&["label"; MAX_LABELS + 1]).unwrap_err(),
            StartError::TooManyLabels
        );
        assert!(span("duplicate").is_none());
        let recording = start(&["valid"]).unwrap();
        assert_eq!(recording.finish().entries.len(), 1);
    }

    #[test]
    fn overlapping_recordings_are_refused_without_changing_the_active_one() {
        let _serial = TEST_SESSION.lock().unwrap();
        let recording = start(&["original"]).unwrap();
        assert_eq!(start(&["other"]).unwrap_err(), StartError::AlreadyRecording);
        drop(span("original").unwrap());
        let report = recording.finish();
        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.entries[0].label, "original");
        assert_eq!(report.entries[0].calls, 1);
    }

    #[test]
    fn unknown_labels_are_counted_without_growing_the_record() {
        let _serial = TEST_SESSION.lock().unwrap();
        let recording = start(&["known"]).unwrap();
        assert!(span("unknown").is_none());
        assert!(span("another").is_none());
        drop(span("known").unwrap());
        let report = recording.finish();
        assert_eq!(report.unknown_labels, 2);
        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.entries[0].calls, 1);
    }

    #[test]
    fn filtered_recording_ignores_unlisted_labels() {
        let _serial = TEST_SESSION.lock().unwrap();
        let recording = start_filtering(&["focused", "second"]).unwrap();
        assert!(span("other.subsystem").is_none());
        drop(span("second").unwrap());
        drop(span("focused").unwrap());
        let report = recording.finish();
        assert_eq!(report.unknown_labels, 0);
        assert_eq!(report.unfinished_spans, 0);
        assert_eq!(
            report
                .entries
                .iter()
                .map(|entry| (entry.label, entry.calls))
                .collect::<Vec<_>>(),
            [("focused", 1), ("second", 1)],
        );
    }

    #[test]
    fn late_spans_are_reported_and_cannot_enter_a_later_session() {
        let _serial = TEST_SESSION.lock().unwrap();
        let recording = start(&["old"]).unwrap();
        let late = span("old").unwrap();
        let report = recording.finish();
        assert_eq!(report.unfinished_spans, 1);
        assert_eq!(report.entries[0].calls, 0);
        assert_eq!(report.entries[0].elapsed_ns, 0);

        let next = start(&["new"]).unwrap();
        drop(late);
        drop(span("new").unwrap());
        let report = next.finish();
        assert_eq!(report.entries[0].label, "new");
        assert_eq!(report.entries[0].calls, 1);
        assert_eq!(report.unknown_labels, 0);
        assert_eq!(report.unfinished_spans, 0);
    }

    #[test]
    fn an_abandoned_recordings_late_span_cannot_enter_a_later_session() {
        let _serial = TEST_SESSION.lock().unwrap();
        let recording = start(&["old"]).unwrap();
        let late = span("old").unwrap();
        drop(recording);
        let next = start(&[]).unwrap();
        drop(late);
        let report = next.finish();
        assert!(report.entries.is_empty());
        assert_eq!(report.unknown_labels, 0);
        assert_eq!(report.unfinished_spans, 0);
    }

    #[test]
    fn all_max_labels_fit_and_remain_distinct_in_input_order() {
        let labels: Vec<&'static str> = (0..MAX_LABELS)
            .map(|i| -> &'static str { Box::leak(format!("lbl.{i:03}").into_boxed_str()) })
            .collect();
        let _serial = TEST_SESSION.lock().unwrap();
        let recording = start(&labels).unwrap();
        for &label in labels.iter().rev() {
            drop(span(label).unwrap());
        }
        let report = recording.finish();
        assert_eq!(report.entries.len(), MAX_LABELS);
        assert!(
            report
                .entries
                .iter()
                .zip(&labels)
                .all(|(entry, &label)| entry.label == label && entry.calls == 1)
        );
        assert_eq!(report.unknown_labels, 0);
        assert_eq!(report.unfinished_spans, 0);
    }

    #[test]
    fn concurrent_threads_contribute_to_the_same_recording() {
        let _serial = TEST_SESSION.lock().unwrap();
        let recording = start(&["worker", "aux"]).unwrap();
        std::thread::scope(|threads| {
            for _ in 0..8 {
                threads.spawn(|| {
                    for _ in 0..64 {
                        let _a = span("worker").unwrap();
                        drop(span("aux").unwrap());
                    }
                });
            }
        });
        let report = recording.finish();
        assert_eq!(report.entries[0].calls, 512);
        assert_eq!(report.entries[1].calls, 512);
        assert!(report.entries[0].elapsed_ns >= report.entries[1].elapsed_ns);
        assert_eq!(report.unknown_labels, 0);
        assert_eq!(report.unfinished_spans, 0);
    }
}
