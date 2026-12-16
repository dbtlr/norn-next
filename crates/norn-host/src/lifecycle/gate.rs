//! The entry gate: the lock over one entry's lifecycle state, the count of
//! every time it has been taken, and the signal a waiter outside it is woken
//! by.
//!
//! **Every hold of an entry's state begins in a take of this module's** —
//! [`EntryGate::lock`], or its bounded form [`EntryGate::lock_until`] — and
//! every take counts itself. The mutex is private to this module, so no lock
//! site elsewhere can take the state without moving the count, and the count
//! moves while the taker holds the gate. A holder that reads
//! [`EntryGate::times_taken`] twice without giving the gate back reads the
//! same number both times; a holder that gave it back and took it again
//! between the two readings reads a difference of at least one, its own
//! retake. That difference is how a read attests that the statement it
//! establishes on ran under one continuous hold.
//!
//! **Every hold ends in [`GateHold`]'s drop, and that is where the signal
//! moves.** A hold reads the state's [`Stanced::stance`] as it is taken and
//! again as it ends, and where the two differ it moves the gate's signal and
//! wakes every waiter on it. A publication that changes only counters inside
//! one stance wakes nobody. A from-zero build's watcher withdrawal also moves the shared
//! signal through an adapter that retains neither the gate nor coverage.
//! The lock order is the gate,
//! then the signal. A holder of the gate may take the signal; a waiter on the
//! signal holds nothing else, so no holder of the signal waits for the gate.
//!
//! **A take can be bounded, and work can be left for the next hold.**
//! [`EntryGate::lock_until`] waits for the gate no later than a deadline:
//! every hold's end, once the gate is back, wakes the takers waiting that way,
//! and a taker waiting that way holds nothing but the lock that counts it, so
//! it never waits on the gate while holding it. A caller that owes the state
//! a write and must not wait for the gate — a demand lease going back from its
//! drop, whatever thread drops it, and a read past its query, giving its pin
//! back, giving back a queue slot its dispatch took, or leaving the verdict on
//! damage it met — leaves it with [`EntryGate::run_under_the_next_hold`], and
//! the next take of the gate runs it before its taker reads the state.

use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering, fence};
use std::sync::{Arc, Condvar, LockResult, Mutex, MutexGuard, PoisonError, TryLockError};
use std::task::{Wake, Waker};
use std::time::Instant;

#[cfg(feature = "evidence")]
static GATE_WAITS: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "evidence")]
static GATE_WAIT_NS: AtomicU64 = AtomicU64::new(0);

/// Process-cumulative contended `EntryGate::lock_until` condvar wait iterations
/// and total wait time in nanoseconds.
#[cfg(feature = "evidence")]
pub(crate) fn gate_wait_counts() -> (u64, u64) {
    (
        GATE_WAITS.load(Ordering::Relaxed),
        GATE_WAIT_NS.load(Ordering::Relaxed),
    )
}

/// The part of a gated state a waiter outside the gate waits on.
///
/// [`Stanced::stance`] is read at both ends of every hold, and
/// [`Stanced::end_hold`] runs at the end of every hold before the second
/// reading: it is the one place a fact about the history of the state's
/// holds, rather than about one instant of it, is recorded.
pub(super) trait Stanced {
    /// What a waiter is woken by a change of.
    type Stance: Copy + Eq;
    /// Resources retired under the gate whose destructors run after unlocking.
    type AfterHold: Default;

    /// The stance the state stands at.
    fn stance(&self) -> Self::Stance;

    /// Record what this hold left, as the hold ends.
    fn end_hold(&mut self);

    /// Answer a hold that moved the stance from `opened` to where it stands
    /// now, under the gate, after [`Stanced::end_hold`]. The default does
    /// nothing.
    fn stance_moved(&mut self, opened: Self::Stance) {
        let _ = opened;
    }

    fn take_after_hold(&mut self) -> Self::AfterHold {
        Self::AfterHold::default()
    }
}

/// The lock over one entry's state, counting each time it is taken.
pub(super) struct EntryGate<T> {
    state: Mutex<T>,
    /// Times [`EntryGate::lock`] has handed out the state. Moved only by a
    /// caller that holds the gate, so a reading under the gate is stable for
    /// as long as that hold lasts.
    taken: AtomicU64,
    /// The stance's generation: moved by every hold that ended at a stance
    /// other than the one it began at. Taken under the gate or by a waiter
    /// holding nothing else.
    signal: Arc<StanceSignal>,
    /// The takers waiting for the gate by a deadline, and how many holds have
    /// ended while any of them waited.
    release: Mutex<Released>,
    /// Atomic mirror of `release.waiting` so uncontended `FreedOnDrop::drop`
    /// releases skip locking `release`. Synchronized with `state` unlock via
    /// `SeqCst` fence/RMW so no deadline waiter can miss a wake.
    waiting_count: AtomicUsize,
    /// Notified as a hold ends, once the gate is back, where a taker waits by
    /// a deadline.
    freed: Condvar,
    /// Writes a caller that could not wait for the gate left for the next
    /// hold, run by that hold before its taker reads the state.
    deferred: Mutex<Vec<Deferred<T>>>,
    /// Whether `deferred` holds work, so a take that finds none reads it
    /// without taking that lock.
    has_deferred: AtomicBool,
    /// A case's hook, run once by the next read acquisition that lets this
    /// gate go, in the instant after the guard goes back: the window a change
    /// published there has to wake the read from.
    #[cfg(test)]
    let_go_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

/// Shared notification only. A watcher wake retains no entry or watcher state,
/// and takes only this signal mutex, never an entry gate or coverage bookkeeping.
#[derive(Default)]
struct StanceSignal {
    generation: Mutex<u64>,
    moved: Condvar,
}

impl Wake for StanceSignal {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.notify();
    }
}

impl StanceSignal {
    fn notify(&self) {
        let mut generation = self
            .generation
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *generation = generation.wrapping_add(1);
        drop(generation);
        self.moved.notify_all();
    }
}

/// A write left for the next hold of a gate.
type Deferred<T> = Box<dyn FnOnce(&mut T) + Send>;

/// The takers waiting for a gate by a deadline, and the holds that ended
/// while any did.
#[derive(Default)]
struct Released {
    waiting: usize,
    ended: u64,
}

/// One hold of an entry gate: the state, reached through `Deref`, and the
/// stance the hold began at.
///
/// **Its drop is where the stance's signal moves.** The guard goes after the
/// drop's own body, so the signal moves while the gate is still held, and a
/// waiter that read the generation under the gate and let the gate go cannot
/// miss a change made after it let go. The takers waiting by a deadline are
/// woken by the field after the guard, once the gate is back.
pub(super) struct GateHold<'g, T: Stanced> {
    signal: &'g StanceSignal,
    opened: T::Stance,
    guard: MutexGuard<'g, T>,
    /// Declared after the guard, so it drops once the gate is back. Nothing
    /// reads it: its drop is its whole work.
    _freed: FreedOnDrop<'g>,
    // Rust drops fields in declaration order: the guard and notification go first.
    after_hold: T::AfterHold,
}

/// What wakes the takers waiting for a gate by a deadline, as a hold's last
/// field to drop.
struct FreedOnDrop<'g> {
    waiting_count: &'g AtomicUsize,
    release: &'g Mutex<Released>,
    freed: &'g Condvar,
}

impl Drop for FreedOnDrop<'_> {
    /// Wake every taker waiting by a deadline, where one waits.
    ///
    /// This drops immediately after `GateHold::guard` unlocks `state`. A
    /// `SeqCst` fence orders that unlock before reading `waiting_count`,
    /// pairing with the `SeqCst` increment `lock_until` performs before its
    /// post-registration `state.try_lock()`, so the uncontended fast path
    /// avoids locking `release` without ever losing a wake.
    fn drop(&mut self) {
        fence(Ordering::SeqCst);
        if self.waiting_count.load(Ordering::Acquire) == 0 {
            return;
        }
        let mut released = self.release.lock().unwrap_or_else(PoisonError::into_inner);
        if released.waiting > 0 {
            released.ended = released.ended.wrapping_add(1);
            drop(released);
            self.freed.notify_all();
        }
    }
}

impl<T: Stanced> Deref for GateHold<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T: Stanced> DerefMut for GateHold<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

impl<T: Stanced> Drop for GateHold<'_, T> {
    /// End the hold, and move the signal where the stance changed.
    ///
    /// It runs on an unwinding thread as on any other, so it reads the signal
    /// through a poison rather than panicking a second time: the signal is a
    /// counter, and a counter an unwind left behind still counts.
    fn drop(&mut self) {
        self.guard.end_hold();
        if self.guard.stance() != self.opened {
            self.guard.stance_moved(self.opened);
            self.signal.notify();
        }
        self.after_hold = self.guard.take_after_hold();
    }
}

impl<T> EntryGate<T> {
    pub(super) fn new(state: T) -> Self {
        EntryGate {
            state: Mutex::new(state),
            taken: AtomicU64::new(0),
            signal: Arc::new(StanceSignal::default()),
            release: Mutex::new(Released::default()),
            waiting_count: AtomicUsize::new(0),
            freed: Condvar::new(),
            deferred: Mutex::new(Vec::new()),
            has_deferred: AtomicBool::new(false),
            #[cfg(test)]
            let_go_hook: Mutex::new(None),
        }
    }

    pub(super) fn stance_waker(&self) -> Waker {
        Waker::from(Arc::clone(&self.signal))
    }

    /// Run `hook` once, in the instant after the next read acquisition lets
    /// this gate go.
    #[cfg(test)]
    pub(super) fn when_a_read_lets_go(&self, hook: impl FnOnce() + Send + 'static) {
        *self.let_go_hook.lock().expect("let-go hook poisoned") = Some(Box::new(hook));
    }

    /// Run the hook a case set, where it set one. The caller holds no hold of
    /// this gate.
    #[cfg(test)]
    pub(super) fn run_the_let_go_hook(&self) {
        let hook = self
            .let_go_hook
            .lock()
            .expect("let-go hook poisoned")
            .take();
        if let Some(hook) = hook {
            hook();
        }
    }

    /// How many times the gate has been taken, over the entry's life.
    ///
    /// **Read it under the gate.** The mutex orders every move of the count
    /// before the hold that reads it, so two readings inside one hold are
    /// equal and a retake between them is a difference.
    pub(super) fn times_taken(&self) -> u64 {
        self.taken.load(Ordering::Relaxed)
    }

    /// The stance's generation as it stands.
    ///
    /// **Read it under the gate**, and pass it to
    /// [`EntryGate::wait_for_the_stance_to_move`] once the gate is given back:
    /// every hold that changes the stance moves the generation before it
    /// gives the gate back, so a reading taken under the gate is behind every
    /// change made after that hold.
    pub(super) fn stance_generation(&self) -> u64 {
        *self
            .signal
            .generation
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Wait until the stance's generation moves past `seen`, or until
    /// `deadline`, and answer whether it moved.
    ///
    /// **The caller holds no hold of this gate.** The wait holds the signal
    /// alone, which no holder of the signal waits on the gate while holding,
    /// so a holder of the gate that moves the signal is never waiting on this
    /// wait. A deadline already past answers at once.
    pub(super) fn wait_for_the_stance_to_move(&self, seen: u64, deadline: Instant) -> bool {
        let generation = self
            .signal
            .generation
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let remaining = deadline.saturating_duration_since(Instant::now());
        let (generation, _) = self
            .signal
            .moved
            .wait_timeout_while(generation, remaining, |generation| *generation == seen)
            .unwrap_or_else(PoisonError::into_inner);
        *generation != seen
    }

    /// Whether a hold unwound while it stood, poisoning the gate.
    ///
    /// Asked without taking the gate, so it counts no take and runs none of
    /// the writes left for the next hold. A gate poisoned after this answers
    /// is still poisoned at the take that follows, and that take answers the
    /// poison itself.
    pub(super) fn is_poisoned(&self) -> bool {
        self.state.is_poisoned()
    }

    /// Clear a poisoned gate, for a case that poisoned it on purpose.
    #[cfg(test)]
    pub(super) fn clear_poison(&self) {
        self.state.clear_poison();
    }
}

impl<T: Stanced> EntryGate<T> {
    /// Take the gate, waiting for it, and count the take.
    ///
    /// The count moves after the mutex is held, so every move of it happens
    /// inside a hold; a poisoned gate is still a gate taken, and is counted.
    pub(super) fn lock(&self) -> LockResult<GateHold<'_, T>> {
        let locked = self.state.lock();
        self.taken.fetch_add(1, Ordering::Relaxed);
        match locked {
            Ok(guard) => Ok(self.hold(guard)),
            Err(poisoned) => Err(PoisonError::new(self.hold(poisoned.into_inner()))),
        }
    }

    /// Take the gate, waiting for it no later than `deadline`, and count the
    /// take; or, where the deadline passes first, take nothing and answer
    /// nothing.
    ///
    /// The gate is tried once more whatever the clock says, so a caller that
    /// arrives at its deadline takes a free gate rather than being turned
    /// away from it. **The wait holds no hold of the gate**: it holds the
    /// lock that counts the takers waiting by a deadline, and tries the gate
    /// without blocking under it, and a hold's end wakes it once the gate is
    /// back.
    pub(super) fn lock_until(&self, deadline: Instant) -> Option<LockResult<GateHold<'_, T>>> {
        // Fast path: when the gate is free, take it without touching `release`.
        match self.state.try_lock() {
            Ok(guard) => {
                self.taken.fetch_add(1, Ordering::Relaxed);
                return Some(Ok(self.hold(guard)));
            }
            Err(TryLockError::Poisoned(poisoned)) => {
                self.taken.fetch_add(1, Ordering::Relaxed);
                return Some(Err(PoisonError::new(self.hold(poisoned.into_inner()))));
            }
            Err(TryLockError::WouldBlock) => {}
        }
        struct WaitingGuard<'a>(&'a AtomicUsize);
        impl Drop for WaitingGuard<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::Release);
            }
        }
        let mut released = self.release.lock().unwrap_or_else(PoisonError::into_inner);
        released.waiting += 1;
        // Symmetric fence-fence Dekker ordering: this `SeqCst` fence after
        // incrementing `waiting_count` pairs with `FreedOnDrop::drop`'s
        // `SeqCst` fence after unlocking `state`, guaranteeing either the
        // holder observes `waiting_count > 0` or the `try_lock` below observes
        // the unlocked mutex even when `Mutex::try_lock` uses non-`SeqCst`
        // failure ordering.
        self.waiting_count.fetch_add(1, Ordering::Relaxed);
        let _waiting_guard = WaitingGuard(&self.waiting_count);
        fence(Ordering::SeqCst);
        let taken = loop {
            match self.state.try_lock() {
                Ok(guard) => break Some(Ok(guard)),
                Err(TryLockError::Poisoned(poisoned)) => break Some(Err(poisoned.into_inner())),
                Err(TryLockError::WouldBlock) => {}
            }
            let now = Instant::now();
            let remaining = deadline.saturating_duration_since(now);
            if remaining.is_zero() {
                break None;
            }
            let seen = released.ended;
            released = self
                .freed
                .wait_timeout_while(released, remaining, |released| released.ended == seen)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            #[cfg(feature = "evidence")]
            {
                GATE_WAITS.fetch_add(1, Ordering::Relaxed);
                let elapsed = u64::try_from(now.elapsed().as_nanos()).unwrap_or(u64::MAX);
                GATE_WAIT_NS.fetch_add(elapsed, Ordering::Relaxed);
            }
        };
        released.waiting -= 1;
        drop(_waiting_guard);
        drop(released);
        let taken = taken?;
        self.taken.fetch_add(1, Ordering::Relaxed);
        Some(match taken {
            Ok(guard) => Ok(self.hold(guard)),
            Err(guard) => Err(PoisonError::new(self.hold(guard))),
        })
    }

    /// Leave `work` for the next hold of the gate, which runs it before its
    /// taker reads the state; and run it now, under a hold of its own, where
    /// the gate is free.
    ///
    /// **It never waits for the gate**, so a caller can make a write it owes
    /// from anywhere: from a drop, from a thread a deadline turned away from
    /// the gate, or from a thread that holds the gate itself. The write lands
    /// with whichever hold comes next rather than holding that caller until
    /// the gate is free, and every reader of the state is a later hold, so no
    /// reader misses it. A poisoned gate is read through, as a drop must.
    pub(super) fn run_under_the_next_hold(&self, work: impl FnOnce(&mut T) + Send + 'static) {
        {
            let mut deferred = self.deferred.lock().unwrap_or_else(PoisonError::into_inner);
            deferred.push(Box::new(work));
            self.has_deferred.store(true, Ordering::Release);
        }
        let free = match self.state.try_lock() {
            Ok(guard) => Some(guard),
            Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        };
        if let Some(guard) = free {
            self.taken.fetch_add(1, Ordering::Relaxed);
            drop(self.hold(guard));
        }
    }

    /// Take the gate from a drop, waiting for it, and count the take. Every
    /// drop-side take that waits for an entry gate comes through here: a
    /// withdrawal that did not commit putting the entry back in service, and
    /// the host's destruction tearing each entry down. A demand lease giving
    /// itself back and a read's hold giving its pin back do not wait, and
    /// defer through [`EntryGate::run_under_the_next_hold`] instead, which
    /// reads through poison the same way.
    ///
    /// **It reads through a poisoned gate on every thread**, unwinding or not.
    /// On an unwinding thread a panic here is a second panic and aborts the
    /// process; on any other thread it would stop a drop that gives resources
    /// back partway, and destruction would strand the coverage of every entry
    /// after the poisoned one. Reading through is safe because nothing
    /// recovers a poisoned gate: what a drop writes through the poison is
    /// read by no later holder, since every ordinary take still panics on it,
    /// and that is what keeps the entry unreachable.
    pub(super) fn lock_in_a_drop(&self) -> GateHold<'_, T> {
        self.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Take the gate where it is free, counting the take the way
    /// [`EntryGate::lock`] does. A case's probe of whether a hold stands.
    #[cfg(test)]
    pub(super) fn try_lock(&self) -> std::sync::TryLockResult<GateHold<'_, T>> {
        use std::sync::TryLockError;
        let attempt = self.state.try_lock();
        if !matches!(attempt, Err(TryLockError::WouldBlock)) {
            self.taken.fetch_add(1, Ordering::Relaxed);
        }
        match attempt {
            Ok(guard) => Ok(self.hold(guard)),
            Err(TryLockError::Poisoned(poisoned)) => Err(TryLockError::Poisoned(PoisonError::new(
                self.hold(poisoned.into_inner()),
            ))),
            Err(TryLockError::WouldBlock) => Err(TryLockError::WouldBlock),
        }
    }

    /// A hold over `guard`, opened at the stance the state stands at now, with
    /// the writes left for it run.
    ///
    /// **Every take of the gate comes through here**, so a write left by
    /// [`EntryGate::run_under_the_next_hold`] lands before any taker reads
    /// the state. It runs inside the hold, so a stance it changes moves the
    /// signal where the hold ends, as any other write does.
    fn hold<'g>(&'g self, guard: MutexGuard<'g, T>) -> GateHold<'g, T> {
        let mut hold = GateHold {
            signal: &self.signal,
            opened: guard.stance(),
            guard,
            _freed: FreedOnDrop {
                waiting_count: &self.waiting_count,
                release: &self.release,
                freed: &self.freed,
            },
            after_hold: T::AfterHold::default(),
        };
        if self.has_deferred.load(Ordering::Acquire) {
            let work = {
                let mut deferred = self.deferred.lock().unwrap_or_else(PoisonError::into_inner);
                self.has_deferred.store(false, Ordering::Release);
                std::mem::take(&mut *deferred)
            };
            for write in work {
                write(&mut *hold);
            }
        }
        hold
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A state whose stance is a number a case sets, and which counts the
    /// holds that ended over it.
    #[derive(Default)]
    struct Dial {
        stance: u8,
        holds_ended: u64,
    }

    impl Stanced for Dial {
        type Stance = u8;
        type AfterHold = ();

        fn stance(&self) -> u8 {
            self.stance
        }

        fn end_hold(&mut self) {
            self.holds_ended += 1;
        }
    }

    /// **Retake counts, stance-only signal advances, and unwinding holds.**
    #[test]
    fn hold_tracking_and_stance_signals_cover_retake_mutation_and_unwind() {
        // A continuous hold reads one count; a retake reads a difference.
        let gate = EntryGate::new(Dial::default());
        let held = gate.lock().expect("a fresh gate");
        let opening = gate.times_taken();
        assert_eq!(
            gate.times_taken(),
            opening,
            "a continuous hold read two different counts"
        );
        drop(held);
        let _retaken = gate.lock().expect("a fresh gate");
        assert_eq!(
            gate.times_taken() - opening,
            1,
            "a hold given back and taken again read no retake"
        );
        drop(_retaken);

        // The signal moves with the stance and with nothing else.
        let gate = EntryGate::new(Dial::default());
        let seen = gate.stance_generation();
        gate.lock().expect("a fresh gate").stance = 0;
        assert_eq!(
            gate.stance_generation(),
            seen,
            "a hold that left the stance where it was moved the signal"
        );
        gate.lock().expect("a fresh gate").stance = 1;
        assert_eq!(
            gate.stance_generation(),
            seen.wrapping_add(1),
            "a hold that changed the stance did not move the signal once"
        );
        assert_eq!(gate.lock().expect("a fresh gate").holds_ended, 2);

        // A hold that unwinds after changing the stance still moves the signal.
        let gate = EntryGate::new(Dial::default());
        let seen = gate.stance_generation();
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut held = gate.lock().expect("a fresh gate");
            held.stance = 1;
            panic!("the hold unwinds after changing the stance");
        }));
        assert!(unwound.is_err(), "the hold did not unwind");
        assert_eq!(
            gate.stance_generation(),
            seen.wrapping_add(1),
            "a hold that unwound after changing the stance did not move the signal"
        );
    }

    /// **Bounded takes and stance waiters respect deadlines and wake promptly on
    /// release or stance change.**
    #[test]
    fn bounded_take_and_stance_waiter_respect_deadlines_and_wake_promptly() {
        let gate = EntryGate::new(Dial::default());
        let held = gate.lock().expect("a fresh gate");
        std::thread::scope(|scope| {
            assert!(
                scope
                    .spawn(|| gate
                        .lock_until(Instant::now() + Duration::from_millis(10))
                        .is_none())
                    .join()
                    .expect("the bounded take"),
                "a take bounded by a passed deadline took a held gate"
            );
            let taker = scope.spawn(|| {
                let started = Instant::now();
                let taken = gate
                    .lock_until(Instant::now() + Duration::from_secs(60))
                    .is_some();
                (taken, started.elapsed())
            });
            std::thread::sleep(Duration::from_millis(100));
            drop(held);
            let (taken, waited) = taker.join().expect("the bounded take");
            assert!(taken, "a bounded take found no gate once the hold ended");
            assert!(
                waited < Duration::from_secs(30),
                "the bounded take waited out its deadline rather than being woken"
            );
        });

        let gate = EntryGate::new(Dial::default());
        let seen = gate.stance_generation();
        assert!(
            !gate.wait_for_the_stance_to_move(seen, Instant::now() + Duration::from_millis(10)),
            "a wait that met no change answered that the stance moved"
        );
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                gate.wait_for_the_stance_to_move(seen, Instant::now() + Duration::from_secs(60))
            });
            std::thread::sleep(Duration::from_millis(100));
            let started = Instant::now();
            gate.lock().expect("a fresh gate").stance = 1;
            assert!(
                waiter.join().expect("the waiter"),
                "the waiter answered without the move"
            );
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the waiter waited out its deadline rather than being woken"
            );
        });
    }

    /// **A write left for the next hold lands before that hold's taker reads
    /// the state**, and a write left over a free gate lands at once.
    #[test]
    fn a_write_left_for_the_next_hold_lands_before_its_taker_reads() {
        let gate = EntryGate::new(Dial::default());
        let held = gate.lock().expect("a fresh gate");
        gate.run_under_the_next_hold(|dial| dial.stance = 3);
        assert_eq!(
            held.stance, 0,
            "a write left for the next hold ran under this one"
        );
        drop(held);
        assert_eq!(gate.lock().expect("a fresh gate").stance, 3);
        // Two holds have ended; a write over a free gate ends a third of its
        // own, which the reading hold below counts before its own end.
        gate.run_under_the_next_hold(|dial| dial.stance = 4);
        let reading = gate.lock().expect("a fresh gate");
        assert_eq!(reading.stance, 4);
        assert_eq!(
            reading.holds_ended, 3,
            "a write over a free gate ran under no hold of its own"
        );
    }

    /// **Stress test for the atomic `waiting_count` fast path**: concurrent
    /// uncontended and bounded-deadline takers must never lose a wake.
    #[test]
    fn atomic_fast_path_never_loses_a_deadline_wake_under_contention() {
        let gate = EntryGate::new(Dial::default());
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..200 {
                        let held = gate
                            .lock_until(Instant::now() + Duration::from_secs(5))
                            .expect("bounded take timed out — lost wake")
                            .expect("gate poisoned");
                        std::thread::yield_now();
                        drop(held);
                    }
                });
            }
        });
        assert_eq!(gate.waiting_count.load(Ordering::SeqCst), 0);
        assert_eq!(gate.times_taken(), 800);
    }
}
