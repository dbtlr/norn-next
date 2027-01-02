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
use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError, channel, sync_channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use norn_config::StateDir;
use norn_config::machine::host_log::HostLog;

use crate::bounds::LAST_LINES_WAIT;

/// Slots for log lines. During exit a flush also takes one slot.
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
    items: SyncSender<Item>,
    counts: Arc<Counts>,
}

enum Item {
    Line(String),
    Flush(Sender<()>),
}

/// What the queue and its log thread both count.
#[derive(Default)]
struct Counts {
    /// Lines being sent, queued or being written. Only zero proves the
    /// queue is idle: a sender can still fail or be overtaken by another.
    pending: AtomicU64,
    /// Failed sends the writer has yet to report.
    dropped: AtomicU64,
}

impl Counts {
    /// Reserve before publishing the line. On success only the writer
    /// retires it, even if the write finishes before the send returns.
    fn track_send(&self, send: impl FnOnce() -> Result<(), TrySendError<Item>>) {
        self.pending.fetch_add(1, Ordering::SeqCst);
        if send().is_err() {
            self.pending.fetch_sub(1, Ordering::SeqCst);
            self.dropped.fetch_add(1, Ordering::SeqCst);
        }
    }
}

fn queue(capacity: usize) -> (Queue, Receiver<Item>) {
    let (items, receiver) = sync_channel(capacity);
    let counts = Arc::new(Counts::default());
    (Queue { items, counts }, receiver)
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
    let (queue, receiver) = queue(QUEUE_LINES);
    {
        let counts = Arc::clone(&queue.counts);
        std::thread::Builder::new()
            .name("norn-log".into())
            .spawn(move || {
                let mut out = Out::open(sink);
                write_from(&receiver, &counts, |line| out.write(line));
            })?;
    }
    // A start that lost a race to another keeps the first queue; this one's
    // sender goes, and its thread ends with it.
    let _ = QUEUE.set(queue);
    Ok(())
}

fn write_from(receiver: &Receiver<Item>, counts: &Counts, mut write: impl FnMut(&str)) {
    #[cfg(feature = "induced-failure")]
    let delay = induced_write_delay();
    while let Ok(item) = receiver.recv() {
        let line = match item {
            Item::Line(line) => line,
            Item::Flush(done) => {
                let _ = done.send(());
                continue;
            }
        };
        #[cfg(feature = "induced-failure")]
        std::thread::sleep(delay);
        let dropped = counts.dropped.swap(0, Ordering::SeqCst);
        if dropped > 0 {
            write(&format!(
                "warning: {dropped} server log lines were dropped while the log was not written"
            ));
        }
        write(&line);
        counts.pending.fetch_sub(1, Ordering::SeqCst);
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
    let line = Item::Line(line.to_string());
    queue.counts.track_send(|| queue.items.try_send(line));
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
        written_within(queue, bound);
    }
}

/// An idle queue needs no wait. Otherwise the writer acknowledges a flush
/// in queue order, after trying every earlier write, even if a sender
/// stopped just after handing its line over. Finding room for the flush
/// and waiting for its reply share one deadline.
fn written_within(queue: &Queue, bound: Duration) -> bool {
    if queue.counts.pending.load(Ordering::SeqCst) == 0 {
        return true;
    }
    let deadline = Instant::now() + bound;
    let (done, reply) = channel();
    let mut flush = Item::Flush(done);
    loop {
        match queue.items.try_send(flush) {
            Ok(()) => {
                return reply
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .is_ok();
            }
            Err(TrySendError::Disconnected(_)) => return false,
            Err(TrySendError::Full(item)) => flush = item,
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(1)));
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

    const PATIENCE: Duration = Duration::from_secs(5);
    const SHORT: Duration = Duration::from_millis(30);

    #[test]
    fn handling_an_earlier_line_cannot_end_the_wait_for_the_exit_line() {
        let (queue, receiver) = queue(4);
        let counts = Arc::clone(&queue.counts);
        let (writing, entered) = sync_channel(1);
        let (release, wait) = sync_channel(1);
        let writer = std::thread::spawn(move || {
            let mut seen = Vec::new();
            write_from(&receiver, &counts, |line| {
                if line == "exit" {
                    writing.send(()).unwrap();
                    wait.recv_timeout(PATIENCE).unwrap();
                }
                seen.push(line.to_owned());
            });
            seen
        });
        // Stop the first sender just after publication. Run the exiting
        // sender before the first can do any bookkeeping after the send.
        queue.counts.track_send(|| {
            queue.items.try_send(Item::Line("earlier".into())).unwrap();
            enqueue(&queue, format_args!("exit"));
            entered.recv_timeout(PATIENCE).unwrap();
            let began = Instant::now();
            assert!(!written_within(&queue, SHORT));
            assert!(began.elapsed() >= SHORT);
            Ok(())
        });

        release.send(()).unwrap();
        let began = Instant::now();
        assert!(written_within(&queue, PATIENCE));
        assert!(began.elapsed() < PATIENCE);
        drop(queue);
        assert_eq!(writer.join().unwrap(), ["earlier", "exit"]);
    }

    #[test]
    fn a_full_queue_drops_only_the_excess_line_and_reports_it_once() {
        let (queue, receiver) = queue(1);
        enqueue(&queue, format_args!("first"));
        enqueue(&queue, format_args!("excess"));
        assert!(!written_within(&queue, SHORT));
        let counts = Arc::clone(&queue.counts);
        let writer = std::thread::spawn(move || {
            let mut seen = Vec::new();
            write_from(&receiver, &counts, |line| seen.push(line.to_owned()));
            seen
        });
        assert!(written_within(&queue, PATIENCE));
        assert!(written_within(&queue, Duration::ZERO));
        enqueue(&queue, format_args!("next"));
        assert!(written_within(&queue, PATIENCE));
        drop(queue);
        assert_eq!(
            writer.join().unwrap(),
            [
                "warning: 1 server log lines were dropped while the log was not written",
                "first",
                "next"
            ]
        );
    }

    #[test]
    fn a_failed_send_still_returning_cannot_hold_up_a_drained_queue() {
        let (queue, receiver) = queue(1);
        enqueue(&queue, format_args!("first"));
        let counts = Arc::clone(&queue.counts);
        std::thread::scope(|scope| {
            queue.counts.track_send(|| {
                let failed = queue.items.try_send(Item::Line("excess".into()));
                assert!(matches!(failed, Err(TrySendError::Full(_))));
                scope.spawn(move || {
                    write_from(&receiver, &counts, |line| assert_eq!(line, "first"));
                });
                assert!(written_within(&queue, PATIENCE));
                failed
            });
            drop(queue);
        });
    }

    #[test]
    fn a_disconnected_queue_creates_no_work_and_cannot_confirm_a_lost_line() {
        let (empty, receiver) = queue(1);
        drop(receiver);
        enqueue(&empty, format_args!("dropped"));
        assert!(written_within(&empty, Duration::ZERO));

        let (lost, receiver) = queue(1);
        enqueue(&lost, format_args!("lost"));
        drop(receiver);
        assert!(!written_within(&lost, Duration::ZERO));
    }

    #[test]
    fn with_no_line_queued_there_is_no_wait() {
        let (queue, _receiver) = queue(1);
        assert!(written_within(&queue, Duration::ZERO));
    }
}
