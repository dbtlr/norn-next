//! The hard deadlines: the start-bound watchdog, the shutdown margin's end
//! and a second signal, each an `_exit` at a moment.
//!
//! **One timer thread holds the armed moment.** It is its own thread, never
//! the I/O thread or a pool's, so nothing a stalled runtime, a host call or a
//! stderr pipe nobody reads is doing can keep it from firing.
//!
//! **Only the start bound says so before it exits.** It queues one line for
//! the log thread and waits a bounded moment for it to be written
//! (`log::last_line`). The timer thread never writes to stderr or takes its
//! lock, so a full pipe or a stalled log thread costs the exit that wait and
//! no more. The other exits write nothing. What the process was waiting on was
//! logged when it was entered.
//!
//! Declared: a process stopped by SIGSTOP holds every wall-clock bound in
//! abeyance, this one included.

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::log::last_line;

/// The exit armed now, if any.
type Armed = Option<Exit>;

/// One armed exit.
#[derive(Clone, Copy)]
struct Exit {
    at: Instant,
    status: u8,
    /// The start bound this exit is the end of, if it is the watchdog's. It
    /// travels with the moment, so only the exit that fires is described.
    start_bound: Option<Duration>,
}

/// What a [`HardExit`] does when its moment comes.
type Fire = Box<dyn Fn(u8, Option<Duration>) + Send + Sync>;

/// The timer thread's armed moment.
pub(crate) struct HardExit {
    armed: Mutex<Armed>,
    changed: Condvar,
    /// What firing does: `_exit` in a host; a record in this crate's tests.
    /// It takes the status and, for the watchdog, the start bound.
    fire: Fire,
}

impl HardExit {
    /// The timer of a host process, whose firing is `_exit`.
    pub(crate) fn start() -> std::io::Result<Arc<HardExit>> {
        HardExit::with(Box::new(|status, start_bound| {
            if let Some(bound) = start_bound {
                last_line(format_args!(
                    "refused: the host did not start to listen within the {} s start bound",
                    bound.as_secs()
                ));
            }
            crate::sys::exit_now(status)
        }))
    }

    /// A timer whose firing is `fire`, on a thread of its own.
    pub(crate) fn with(fire: Fire) -> std::io::Result<Arc<HardExit>> {
        let exit = Arc::new(HardExit {
            armed: Mutex::new(None),
            changed: Condvar::new(),
            fire,
        });
        let timer = Arc::clone(&exit);
        std::thread::Builder::new()
            .name("norn-exit".into())
            .spawn(move || timer.run())?;
        Ok(exit)
    }

    /// A timer that never fires and has no thread, for the cases that build a
    /// host's serving state without being a host process.
    #[cfg(test)]
    pub(crate) fn inert() -> Arc<HardExit> {
        Arc::new(HardExit {
            armed: Mutex::new(None),
            changed: Condvar::new(),
            fire: Box::new(|_, _| {}),
        })
    }

    /// Exit with `status` at `at`, unless an earlier exit is armed already.
    pub(crate) fn arm(&self, at: Instant, status: u8) {
        self.arm_exit(Exit {
            at,
            status,
            start_bound: None,
        });
    }

    /// [`arm`](Self::arm) the start-bound watchdog, `bound` from now.
    pub(crate) fn arm_start_bound(&self, bound: Duration, status: u8) {
        self.arm_exit(Exit {
            at: Instant::now() + bound,
            status,
            start_bound: Some(bound),
        });
    }

    fn arm_exit(&self, exit: Exit) {
        let mut armed = self.armed();
        if armed.is_none_or(|earlier| exit.at < earlier.at) {
            *armed = Some(exit);
            self.changed.notify_all();
        }
    }

    /// Exit with `status` now, from the timer thread.
    pub(crate) fn now(&self, status: u8) {
        *self.armed() = Some(Exit {
            at: Instant::now(),
            status,
            start_bound: None,
        });
        self.changed.notify_all();
    }

    /// Stand the armed exit down: the watchdog, once the host listens.
    pub(crate) fn disarm(&self) {
        *self.armed() = None;
        self.changed.notify_all();
    }

    /// What is armed, for this crate's tests.
    #[cfg(test)]
    pub(crate) fn armed_at(&self) -> Option<(Instant, u8)> {
        self.armed().map(|exit| (exit.at, exit.status))
    }

    fn armed(&self) -> std::sync::MutexGuard<'_, Armed> {
        self.armed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn run(&self) {
        let mut armed = self.armed();
        loop {
            match *armed {
                None => {
                    armed = self
                        .changed
                        .wait(armed)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                Some(Exit {
                    at,
                    status,
                    start_bound,
                }) => {
                    let now = Instant::now();
                    if now >= at {
                        // A host's firing does not return. A test's records
                        // it, and the timer stands down. The lock is held
                        // across it, so a start that would disarm while the
                        // watchdog's line is written waits for the exit
                        // instead of going on to listen.
                        *armed = None;
                        (self.fire)(status, start_bound);
                        continue;
                    }
                    armed = self
                        .changed
                        .wait_timeout(armed, at - now)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    fn recorded() -> (Arc<HardExit>, mpsc::Receiver<(Instant, u8)>) {
        let (fired, firings) = mpsc::channel();
        let fired = Mutex::new(fired);
        let exit = HardExit::with(Box::new(move |status, _| {
            let _ = fired.lock().unwrap().send((Instant::now(), status));
        }))
        .unwrap();
        (exit, firings)
    }

    #[test]
    fn an_armed_exit_fires_at_its_moment_with_its_status() {
        let (exit, firings) = recorded();
        let at = Instant::now() + Duration::from_millis(30);
        exit.arm(at, 1);
        let (fired, status) = firings.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(fired >= at);
        assert_eq!(status, 1);
    }

    #[test]
    fn a_disarmed_exit_does_not_fire_and_the_earlier_of_two_wins() {
        let (exit, firings) = recorded();
        // A distant moment, so the timer cannot fire before the disarm: the
        // disarm clears it, and a later moment armed after it stands, where
        // the earlier would otherwise have won.
        let distant = Instant::now() + Duration::from_secs(60);
        exit.arm(distant, 1);
        exit.disarm();
        assert_eq!(exit.armed_at(), None);
        let later = distant + Duration::from_secs(60);
        exit.arm(later, 1);
        assert_eq!(exit.armed_at(), Some((later, 1)));
        exit.disarm();
        assert!(firings.recv_timeout(Duration::from_millis(100)).is_err());

        exit.arm(Instant::now() + Duration::from_secs(60), 1);
        exit.arm(Instant::now() + Duration::from_millis(10), 0);
        exit.arm(Instant::now() + Duration::from_secs(30), 1);
        let (_, status) = firings.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(status, 0);
    }

    /// The start bound goes with the exit that fires: an earlier exit armed
    /// over the watchdog, or an exit taken now, is not described as it.
    #[test]
    fn only_the_start_bound_exit_that_fires_carries_the_start_bound() {
        let (fired, firings) = mpsc::channel();
        let fired = Mutex::new(fired);
        let exit = HardExit::with(Box::new(move |status, start_bound| {
            let _ = fired.lock().unwrap().send((status, start_bound));
        }))
        .unwrap();
        let next = || firings.recv_timeout(Duration::from_secs(10)).unwrap();
        let short = Duration::from_millis(30);
        let long = Duration::from_secs(60);

        exit.arm_start_bound(short, 1);
        exit.arm(Instant::now() + long, 0);
        assert_eq!(next(), (1, Some(short)));

        exit.arm_start_bound(long, 1);
        exit.arm(Instant::now() + short, 0);
        assert_eq!(next(), (0, None));

        exit.arm_start_bound(long, 1);
        exit.now(1);
        assert_eq!(next(), (1, None));
    }

    #[test]
    fn an_exit_now_fires_at_once() {
        let (exit, firings) = recorded();
        exit.arm(Instant::now() + Duration::from_secs(60), 0);
        exit.now(1);
        let (_, status) = firings.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(status, 1);
    }
}
