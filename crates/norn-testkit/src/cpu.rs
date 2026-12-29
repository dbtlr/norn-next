//! How long the calling thread has run on a processor.
//!
//! A wall clock charges a thread for the time it waited to run. On a machine
//! with more runnable threads than cores that wait can be many times the work
//! itself, so a bound on "how soon did this return" measured on a wall clock
//! fails for what the machine did. The time a thread spent running does not
//! count the waiting, nor a sleep or a blocked read: it follows the work.
//!
//! It is still a clock and not a count. The same work costs more of it beside
//! a busy neighbour that shares its caches, so compare two readings of one
//! kind of work by a ratio with room in it, never for equality.

use std::time::Duration;

/// The processor time the calling thread has used since it started.
///
/// Two readings on one thread subtract into the time that thread ran between
/// them. A reading means nothing on another thread.
pub fn thread_time() -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is a valid `timespec` this call alone writes, and the
    // clock named is the calling thread's own, which every unix this
    // workspace builds for provides.
    let answered = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &raw mut time) };
    assert_eq!(
        answered,
        0,
        "the thread's processor clock: {}",
        std::io::Error::last_os_error()
    );
    let seconds = u64::try_from(time.tv_sec).expect("a processor time is not negative");
    let nanoseconds = u32::try_from(time.tv_nsec).expect("nanoseconds fit a u32");
    Duration::new(seconds, nanoseconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// A sleeping thread is not running, however long it sleeps.
    #[test]
    fn a_sleep_uses_none_of_the_threads_time() {
        let before = thread_time();
        std::thread::sleep(Duration::from_millis(200));
        let used = thread_time() - before;
        assert!(
            used < Duration::from_millis(50),
            "a 200 ms sleep used {used:?} of the thread's time"
        );
    }

    /// A thread that works uses its time, and never more of it than passed.
    #[test]
    fn work_uses_the_threads_time_and_no_more_than_passed() {
        let began = Instant::now();
        let before = thread_time();
        let mut turns = 0u64;
        while thread_time() - before < Duration::from_millis(20) {
            turns = std::hint::black_box(turns + 1);
        }
        let used = thread_time() - before;
        let passed = began.elapsed();
        assert!(turns > 0);
        assert!(
            used <= passed,
            "the thread used {used:?} while only {passed:?} passed"
        );
    }

    /// Each thread has its own clock: work on one is not on another's.
    #[test]
    fn another_threads_work_is_not_on_this_threads_clock() {
        let before = thread_time();
        std::thread::spawn(|| {
            let before = thread_time();
            while thread_time() - before < Duration::from_millis(100) {
                std::hint::black_box(0u64);
            }
        })
        .join()
        .unwrap();
        let used = thread_time() - before;
        assert!(
            used < Duration::from_millis(50),
            "another thread's 100 ms of work put {used:?} on this thread's clock"
        );
    }
}
