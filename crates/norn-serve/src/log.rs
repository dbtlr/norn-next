//! The server log: one plain-text line per lifecycle event, on stderr for a
//! foreground host and in the channel's private log for an auto-launched one.
//!
//! **Every line is best effort, and logging never waits.** A process that
//! [`start`]s the log hands each line to one log thread through a bounded
//! queue; a full queue drops the line and counts it, and the log thread says
//! how many it lost once it writes again. So a sink nobody drains — a stderr
//! pipe nobody reads, a log file on a stalled disk — can stall the log thread
//! alone: it cannot hold the I/O thread, a drain, or a hard deadline. A
//! process about to exit waits at most [`LAST_LINES_WAIT`] for the log thread
//! to write what is queued, and no longer than the writing takes: the start
//! bound's exit and a signal before listening through [`last_line`], a stop
//! and a refusal through [`flush_within`].
//!
//! **An auto-launched host writes [`Sink::Private`]** (`norn-config`'s
//! `HostLog`): `serve.log` in the channel's state directory, rotated at 5 MiB
//! with one previous file, owner-only. The launching client hands it no stream
//! of its own. The log thread opens the file, never the start, so a log that
//! cannot be opened costs the start nothing: the thread writes the reason and
//! every later line to stderr instead, and the client that launched the host
//! has already told its caller, since it opens the same log before launching.
//!
//! Where no log thread was started — this crate's own tests — a line is
//! written from the thread that has it, except by [`last_line`], which drops it.

use std::fmt;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use norn_config::StateDir;
use norn_config::machine::host_log::HostLog;

use crate::bounds::LAST_LINES_WAIT;

/// Lines the queue holds before a further line is dropped.
const QUEUE_LINES: usize = 1024;

/// Where the log thread writes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Sink {
    /// The process's stderr: a foreground or service-managed host.
    Stderr,
    /// The channel's private log file: an auto-launched host.
    Private,
}

/// The log thread's queue, once its thread has started.
static QUEUE: OnceLock<Queue> = OnceLock::new();

struct Queue {
    lines: SyncSender<String>,
    counts: Arc<Counts>,
}

/// What the queue and its log thread both count.
#[derive(Default)]
struct Counts {
    /// Lines handed to the queue.
    sent: AtomicU64,
    /// Lines the log thread has written, or dropped on a failed write.
    written: AtomicU64,
    /// Lines dropped because the queue was full, not yet reported.
    dropped: AtomicU64,
}

/// Start the log thread. Every later [`log`] line goes through its queue.
///
/// The queue is published only once its thread is running: a spawn that
/// fails leaves no queue, so the refusal it causes is still written straight
/// to stderr rather than into a queue nothing reads.
pub(crate) fn start(sink: Sink) -> std::io::Result<()> {
    if QUEUE.get().is_some() {
        return Ok(());
    }
    let (lines, receiver) = sync_channel(QUEUE_LINES);
    let counts = Arc::new(Counts::default());
    {
        let counts = Arc::clone(&counts);
        std::thread::Builder::new()
            .name("norn-log".into())
            .spawn(move || {
                let mut out = Out::open(sink);
                write_from(&receiver, &counts, &mut out);
            })?;
    }
    // A start that lost a race to another keeps the first queue; this one's
    // sender goes, and its thread ends with it.
    let _ = QUEUE.set(Queue { lines, counts });
    Ok(())
}

fn write_from(receiver: &Receiver<String>, counts: &Counts, out: &mut Out) {
    #[cfg(feature = "induced-failure")]
    let delay = induced_write_delay();
    while let Ok(line) = receiver.recv() {
        #[cfg(feature = "induced-failure")]
        std::thread::sleep(delay);
        let dropped = counts.dropped.swap(0, Ordering::SeqCst);
        if dropped > 0 {
            out.write(&format!(
                "warning: {dropped} server log lines were dropped while the log was not written"
            ));
        }
        out.write(&line);
        counts.written.fetch_add(1, Ordering::SeqCst);
    }
}

/// The process suite's late log thread: with `NORN_TEST_LOG_WRITE_DELAY_MS`
/// set, the log thread waits that many milliseconds before each line it
/// writes, as a thread the machine does not schedule would. Unset, it waits
/// for nothing.
#[cfg(feature = "induced-failure")]
fn induced_write_delay() -> Duration {
    std::env::var("NORN_TEST_LOG_WRITE_DELAY_MS")
        .ok()
        .and_then(|millis| millis.parse().ok())
        .map_or(Duration::ZERO, Duration::from_millis)
}

/// The log thread's sink once opened: the private log, or stderr.
enum Out {
    Stderr,
    Private(HostLog),
}

impl Out {
    /// The sink `sink` names, or stderr with the reason the private log
    /// could not be opened.
    fn open(sink: Sink) -> Out {
        if sink == Sink::Stderr {
            return Out::Stderr;
        }
        match StateDir::from_environment().and_then(|state| HostLog::open(&state)) {
            Ok(log) => Out::Private(log),
            Err(error) => {
                write_line(format_args!(
                    "warning: the private host log could not be opened, so this host logs \
                     to stderr: {error}"
                ));
                Out::Stderr
            }
        }
    }

    /// Write `line`. A private log that refuses one line is reported on
    /// stderr with that line; the next line tries the log again.
    fn write(&mut self, line: &str) {
        match self {
            Out::Stderr => write_line(format_args!("{line}")),
            Out::Private(log) => {
                if let Err(error) = log.append(line) {
                    write_line(format_args!(
                        "warning: writing the private host log failed: {error}"
                    ));
                    write_line(format_args!("{line}"));
                }
            }
        }
    }
}

fn write_line(line: fmt::Arguments<'_>) {
    let mut stderr = std::io::stderr().lock();
    let _ = stderr.write_fmt(line);
    let _ = stderr.write_all(b"\n");
}

/// Write one line to the server log.
pub(crate) fn log(line: fmt::Arguments<'_>) {
    #[cfg(test)]
    if capture::offer(&line) {
        return;
    }
    match QUEUE.get() {
        Some(queue) => enqueue(queue, line),
        None => write_line(line),
    }
}

/// Hand `line` to the log thread without waiting, dropping and counting it
/// where the queue is full.
fn enqueue(queue: &Queue, line: fmt::Arguments<'_>) {
    match queue.lines.try_send(line.to_string()) {
        Ok(()) => {
            queue.counts.sent.fetch_add(1, Ordering::SeqCst);
        }
        Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
            queue.counts.dropped.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// The last line of a process about to `_exit`: queued, then given at most
/// [`LAST_LINES_WAIT`] to be written.
///
/// Unlike [`log`], it never writes from the calling thread: with no log thread
/// the line is dropped, since a write to stderr could block the exit. A host
/// process starts the log thread before anything that calls this.
pub(crate) fn last_line(line: fmt::Arguments<'_>) {
    #[cfg(test)]
    if capture::offer(&line) {
        return;
    }
    if let Some(queue) = QUEUE.get() {
        enqueue(queue, line);
        flush_within(LAST_LINES_WAIT);
    }
}

/// Wait at most `bound` for every line queued so far to be written: the last
/// lines of a process that is about to exit, given a bounded chance.
pub(crate) fn flush_within(bound: Duration) {
    if let Some(queue) = QUEUE.get() {
        written_within(&queue.counts, bound);
    }
}

/// Wait until every line sent before the call is written, and no longer than
/// `bound`; whether they were written.
fn written_within(counts: &Counts, bound: Duration) -> bool {
    let sent = counts.sent.load(Ordering::SeqCst);
    let deadline = Instant::now() + bound;
    loop {
        if counts.written.load(Ordering::SeqCst) >= sent {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A test's view of the lines the current thread logs, so a case can assert
/// what a request wrote without reading stderr.
#[cfg(test)]
pub(crate) mod capture {
    use std::cell::RefCell;
    use std::fmt;

    thread_local! {
        static LINES: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    }

    /// Run `body`, returning every line this thread logged meanwhile.
    pub(crate) fn lines_of<R>(body: impl FnOnce() -> R) -> (R, Vec<String>) {
        LINES.with(|lines| *lines.borrow_mut() = Some(Vec::new()));
        let result = body();
        let lines = LINES.with(|lines| lines.borrow_mut().take().unwrap_or_default());
        (result, lines)
    }

    pub(super) fn offer(line: &fmt::Arguments<'_>) -> bool {
        LINES.with(|lines| match lines.borrow_mut().as_mut() {
            Some(held) => {
                held.push(line.to_string());
                true
            }
            None => false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A count of lines sent, with none of them written yet.
    fn sent(lines: u64) -> Arc<Counts> {
        let counts = Arc::new(Counts::default());
        counts.sent.store(lines, Ordering::SeqCst);
        counts
    }

    /// **The wait ends when the lines are written, not at its bound**: a log
    /// thread that is only late costs an exit the time it is late by. The
    /// bound here is one no test run reaches.
    #[test]
    fn the_wait_for_the_last_lines_ends_as_soon_as_they_are_written() {
        let counts = sent(2);
        let bound = Duration::from_secs(600);
        let began = Instant::now();
        let writer = {
            let counts = Arc::clone(&counts);
            std::thread::spawn(move || {
                for _ in 0..2 {
                    std::thread::sleep(Duration::from_millis(20));
                    counts.written.fetch_add(1, Ordering::SeqCst);
                }
            })
        };
        assert!(written_within(&counts, bound));
        assert!(began.elapsed() < bound);
        writer.join().unwrap();
    }

    /// **A log nobody writes costs an exit the bound and no more.**
    #[test]
    fn the_wait_for_the_last_lines_gives_up_at_its_bound() {
        let counts = sent(1);
        let bound = Duration::from_millis(30);
        let began = Instant::now();
        assert!(!written_within(&counts, bound));
        assert!(began.elapsed() >= bound);
    }

    /// Nothing queued is nothing to wait for.
    #[test]
    fn with_no_line_queued_there_is_no_wait() {
        assert!(written_within(&sent(0), Duration::from_secs(600)));
    }
}
