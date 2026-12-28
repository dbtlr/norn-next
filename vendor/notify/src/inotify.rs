//! Watcher implementation for the inotify Linux API
//!
//! The inotify API provides a mechanism for monitoring filesystem events.  Inotify can be used to
//! monitor individual files, or to monitor directories.  When a directory is monitored, inotify
//! will return events for the directory itself, and for files inside the directory.

use super::event::*;
use super::{Config, Error, ErrorKind, EventHandler, RecursiveMode, Result, Watcher};
use crate::{bounded, unbounded, BoundSender, Receiver, Sender};
use inotify as inotify_sys;
use inotify_sys::{EventMask, Inotify};
use std::env;
use std::os::unix::io::{AsRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

mod watched;
use watched::Watched;

const INOTIFY: mio::Token = mio::Token(0);
const MESSAGE: mio::Token = mio::Token(1);

/// How long the loop waits for an event before it tries again to open a tree that
/// was cut off, of which no event tells.
const LOOK_AGAIN: Duration = Duration::from_secs(1);

// The EventLoop will set up a mio::Poll and use it to wait for the following:
//
// -  messages telling it what to do
//
// -  events telling it that something has happened on one of the watched files.

struct EventLoop {
    running: bool,
    poll: mio::Poll,
    event_loop_waker: Arc<mio::Waker>,
    event_loop_tx: Sender<EventLoopMsg>,
    event_loop_rx: Receiver<EventLoopMsg>,
    inotify: Option<Inotify>,
    event_handler: Box<dyn EventHandler>,
    watched: Watched,
    rename_event: Option<Event>,
}

/// Watcher implementation based on inotify
#[derive(Debug)]
pub struct INotifyWatcher {
    channel: Sender<EventLoopMsg>,
    waker: Arc<mio::Waker>,
}

enum EventLoopMsg {
    AddWatch(PathBuf, RecursiveMode, Sender<Result<()>>),
    RemoveWatch(PathBuf, Sender<Result<()>>),
    Shutdown,
    Configure(Config, BoundSender<Result<bool>>),
    Watches(Sender<(RawFd, Vec<(i32, PathBuf)>)>),
}

/// A failed path may be left uncovered; exhausted process resources may not.
fn is_path_io_error(error: &std::io::Error) -> bool {
    !matches!(
        error.raw_os_error(),
        Some(libc::EMFILE | libc::ENFILE | libc::ENOMEM | libc::ENOBUFS | libc::EINTR)
    )
}

impl EventLoop {
    pub fn new(
        inotify: Inotify,
        event_handler: Box<dyn EventHandler>,
        follow_links: bool,
    ) -> Result<Self> {
        let (event_loop_tx, event_loop_rx) = unbounded::<EventLoopMsg>();
        let poll = mio::Poll::new()?;

        let event_loop_waker = Arc::new(mio::Waker::new(poll.registry(), MESSAGE)?);

        let inotify_fd = inotify.as_raw_fd();
        let mut evented_inotify = mio::unix::SourceFd(&inotify_fd);
        poll.registry()
            .register(&mut evented_inotify, INOTIFY, mio::Interest::READABLE)?;

        let event_loop = EventLoop {
            running: true,
            poll,
            event_loop_waker,
            event_loop_tx,
            event_loop_rx,
            inotify: Some(inotify),
            event_handler,
            watched: Watched::new(follow_links),
            rename_event: None,
        };
        Ok(event_loop)
    }

    // Run the event loop.
    pub fn run(self) {
        let _ = thread::Builder::new()
            .name("notify-rs inotify loop".to_string())
            .spawn(|| self.event_loop_thread());
    }

    fn event_loop_thread(mut self) {
        let mut events = mio::Events::with_capacity(16);
        loop {
            // Wait for something to happen.
            let at_most = self.watched.is_cut_off().then_some(LOOK_AGAIN);
            match self.poll.poll(&mut events, at_most) {
                Err(ref e) if matches!(e.kind(), std::io::ErrorKind::Interrupted) => {
                    // System call was interrupted, we will retry
                    // TODO: Not covered by tests (to reproduce likely need to setup signal handlers)
                }
                Err(e) => panic!("poll failed: {}", e),
                Ok(()) => {}
            }

            // Process whatever happened.
            for event in &events {
                self.handle_event(event);
            }
            if let (true, Some(inotify)) = (events.is_empty(), &self.inotify) {
                match self.watched.look_where_cut_off(inotify) {
                    Ok(false) => {}
                    looked => tell_rescan(&mut *self.event_handler, looked.map(drop)),
                }
            }

            // Stop, if we're done.
            if !self.running {
                break;
            }
        }
    }

    // Handle a single event.
    fn handle_event(&mut self, event: &mio::event::Event) {
        match event.token() {
            MESSAGE => {
                // The channel is readable - handle messages.
                self.handle_messages()
            }
            INOTIFY => {
                // inotify has something to tell us.
                self.handle_inotify()
            }
            _ => unreachable!(),
        }
    }

    fn handle_messages(&mut self) {
        while let Ok(msg) = self.event_loop_rx.try_recv() {
            match msg {
                EventLoopMsg::AddWatch(path, recursive_mode, tx) => {
                    let _ = tx.send(match &self.inotify {
                        Some(inotify) => {
                            self.watched
                                .ask(inotify, path, recursive_mode.is_recursive())
                        }
                        None => Ok(()),
                    });
                }
                EventLoopMsg::RemoveWatch(path, tx) => {
                    let _ = tx.send(match &self.inotify {
                        Some(inotify) => self.watched.unask(inotify, &path),
                        None => Ok(()),
                    });
                }
                EventLoopMsg::Shutdown => {
                    // The watches go with it.
                    if let Some(inotify) = self.inotify.take() {
                        let _ = inotify.close();
                    }
                    self.running = false;
                    break;
                }
                EventLoopMsg::Configure(config, tx) => {
                    self.configure_raw_mode(config, tx);
                }
                EventLoopMsg::Watches(tx) => {
                    let inotify = self.inotify.as_ref().map_or(-1, AsRawFd::as_raw_fd);
                    let _ = tx.send((inotify, self.watched.all()));
                }
            }
        }
    }

    fn configure_raw_mode(&mut self, _config: Config, tx: BoundSender<Result<bool>>) {
        tx.send(Ok(false))
            .expect("configuration channel disconnected");
    }

    fn handle_inotify(&mut self) {
        let mut buffer = [0; 1024];
        // Read all buffers available.
        while let Some(ref mut inotify) = self.inotify {
            match inotify.read_events(&mut buffer) {
                Ok(events) => {
                    let mut num_events = 0;
                    for event in events {
                        log::trace!("inotify event: {event:?}");

                        num_events += 1;
                        if event.mask.contains(EventMask::Q_OVERFLOW) {
                            // A directory made, moved or removed among the
                            // lost events has no other event to say so. As for
                            // one directory, the table comes before the report.
                            let looked = self.watched.look_everywhere(inotify);
                            tell_rescan(&mut *self.event_handler, looked);
                        } else if self.watched.is_cut_off()
                            && self.watched.path(&event.wd).is_some()
                        {
                            // The handler can take this event for a sign that it
                            // was told of everything before it. It was not, where
                            // that was in a directory with no watch, and is not
                            // until this succeeds.
                            //
                            // An event of a watch that is gone is passed over. To
                            // look at another directory in the tree's place makes
                            // one, and would go on without end.
                            let looked = self.watched.look_where_cut_off(inotify);
                            tell_rescan(&mut *self.event_handler, looked.map(drop));
                        }

                        let path = match event.name {
                            Some(name) => self.watched.path(&event.wd).map(|root| root.join(name)),
                            None => self.watched.path(&event.wd),
                        };

                        let path = match path {
                            Some(path) => path,
                            None => {
                                log::debug!("inotify event with unknown descriptor: {event:?}");
                                continue;
                            }
                        };

                        let mut evs = Vec::new();

                        if event.mask.contains(EventMask::MOVED_FROM) {
                            let event =
                                Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::From)))
                                    .add_path(path.clone())
                                    .set_tracker(event.cookie as usize);

                            self.rename_event = Some(event.clone());

                            evs.push(event);
                        } else if event.mask.contains(EventMask::MOVED_TO) {
                            evs.push(
                                Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::To)))
                                    .set_tracker(event.cookie as usize)
                                    .add_path(path.clone()),
                            );

                            let trackers_match =
                                self.rename_event.as_ref().and_then(|e| e.tracker())
                                    == Some(event.cookie as usize);

                            if trackers_match {
                                let rename_event = self.rename_event.take().unwrap(); // unwrap is safe because `rename_event` must be set at this point
                                evs.push(
                                    Event::new(EventKind::Modify(ModifyKind::Name(
                                        RenameMode::Both,
                                    )))
                                    .set_tracker(event.cookie as usize)
                                    .add_some_path(rename_event.paths.first().cloned())
                                    .add_path(path.clone()),
                                );
                            }
                        }
                        if event.mask.contains(EventMask::MOVE_SELF) {
                            evs.push(
                                Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::From)))
                                    .add_path(path.clone()),
                            );
                            // TODO stat the path and get to new path
                            // - emit To and Both events
                            // - change prefix for further events
                        }
                        if event.mask.contains(EventMask::CREATE) {
                            evs.push(
                                Event::new(EventKind::Create(
                                    if event.mask.contains(EventMask::ISDIR) {
                                        CreateKind::Folder
                                    } else {
                                        CreateKind::File
                                    },
                                ))
                                .add_path(path.clone()),
                            );
                        }
                        if event.mask.contains(EventMask::DELETE) {
                            evs.push(
                                Event::new(EventKind::Remove(
                                    if event.mask.contains(EventMask::ISDIR) {
                                        RemoveKind::Folder
                                    } else {
                                        RemoveKind::File
                                    },
                                ))
                                .add_path(path.clone()),
                            );
                        }
                        if event.mask.contains(EventMask::DELETE_SELF) {
                            let remove_kind = if self.watched.is_dir(&event.wd) {
                                RemoveKind::Folder
                            } else {
                                RemoveKind::File
                            };
                            evs.push(
                                Event::new(EventKind::Remove(remove_kind)).add_path(path.clone()),
                            );
                        }
                        if event.mask.contains(EventMask::MODIFY) {
                            evs.push(
                                Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)))
                                    .add_path(path.clone()),
                            );
                        }
                        if event.mask.contains(EventMask::CLOSE_WRITE) {
                            evs.push(
                                Event::new(EventKind::Access(AccessKind::Close(AccessMode::Write)))
                                    .add_path(path.clone()),
                            );
                        }
                        if event.mask.contains(EventMask::CLOSE_NOWRITE) {
                            evs.push(
                                Event::new(EventKind::Access(AccessKind::Close(AccessMode::Read)))
                                    .add_path(path.clone()),
                            );
                        }
                        if event.mask.contains(EventMask::ATTRIB) {
                            evs.push(
                                Event::new(EventKind::Modify(ModifyKind::Metadata(
                                    MetadataKind::Any,
                                )))
                                .add_path(path.clone()),
                            );
                        }
                        if event.mask.contains(EventMask::OPEN) {
                            evs.push(
                                Event::new(EventKind::Access(AccessKind::Open(AccessMode::Any)))
                                    .add_path(path.clone()),
                            );
                        }

                        if event.mask.contains(EventMask::UNMOUNT) {
                            // What was on the volume has gone with no event of
                            // its own.
                            evs.push(
                                Event::new(EventKind::Remove(RemoveKind::Folder))
                                    .add_path(path.clone()),
                            );
                        }

                        // The table comes before the report. See `watched`.
                        let looked = match event.name {
                            _ if event.mask.contains(EventMask::IGNORED) => {
                                self.watched.dropped(inotify, &event.wd);
                                Ok(())
                            }
                            _ if event.mask.contains(EventMask::UNMOUNT) => {
                                self.watched.unmounted(inotify, &event.wd)
                            }
                            Some(name) if event.mask.contains(EventMask::ISDIR) => {
                                // A change of mode matters only where something
                                // could not be read.
                                if event.mask.contains(EventMask::ATTRIB)
                                    && !self.watched.is_unread(&event.wd, name)
                                {
                                    Ok(())
                                } else {
                                    self.watched.look(inotify, &event.wd, name)
                                }
                            }
                            None if event.mask.contains(EventMask::ATTRIB) => {
                                // The event names the root alone, and says
                                // nothing of what was found below it.
                                match self.watched.look_again(inotify, &event.wd) {
                                    Ok(true) => {
                                        tell_rescan(&mut *self.event_handler, Ok(()));
                                        Ok(())
                                    }
                                    looked => looked.map(drop),
                                }
                            }
                            _ => Ok(()),
                        };

                        for ev in evs {
                            self.event_handler.handle_event(Ok(ev));
                        }
                        // A directory that has gone again or is denied is no
                        // error. A resource that ran out is, the inotify limit
                        // included: it ends reliable coverage.
                        if let Err(error) = looked {
                            self.event_handler.handle_event(Err(error));
                        }
                    }

                    // All events read. Break out.
                    if num_events == 0 {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    // No events read. Break out.
                    break;
                }
                Err(e) => {
                    self.event_handler.handle_event(Err(Error::io(e)));
                }
            }
        }
    }
}

/// Tell `handler` to read everything again, and how the table was brought up to
/// date for that.
fn tell_rescan(handler: &mut dyn EventHandler, looked: Result<()>) {
    handler.handle_event(Ok(Event::new(EventKind::Other).set_flag(Flag::Rescan)));
    if let Err(error) = looked {
        handler.handle_event(Err(error));
    }
}

impl INotifyWatcher {
    fn from_event_handler(
        event_handler: Box<dyn EventHandler>,
        follow_links: bool,
    ) -> Result<Self> {
        let inotify = Inotify::init()?;
        let event_loop = EventLoop::new(inotify, event_handler, follow_links)?;
        let channel = event_loop.event_loop_tx.clone();
        let waker = event_loop.event_loop_waker.clone();
        event_loop.run();
        Ok(INotifyWatcher { channel, waker })
    }

    /// The number of the inotify descriptor, and the number and path of each watch
    /// the watcher has on it.
    #[doc(hidden)]
    pub fn watches(&self) -> (RawFd, Vec<(i32, PathBuf)>) {
        let (tx, rx) = unbounded();
        self.channel.send(EventLoopMsg::Watches(tx)).unwrap();
        self.waker.wake().unwrap();
        rx.recv().unwrap()
    }

    fn watch_inner(&mut self, path: &Path, recursive_mode: RecursiveMode) -> Result<()> {
        let pb = if path.is_absolute() {
            path.to_owned()
        } else {
            let p = env::current_dir().map_err(Error::io)?;
            p.join(path)
        };
        let (tx, rx) = unbounded();
        let msg = EventLoopMsg::AddWatch(pb, recursive_mode, tx);

        // we expect the event loop to live and reply => unwraps must not panic
        self.channel.send(msg).unwrap();
        self.waker.wake().unwrap();
        rx.recv().unwrap()
    }

    fn unwatch_inner(&mut self, path: &Path) -> Result<()> {
        let pb = if path.is_absolute() {
            path.to_owned()
        } else {
            let p = env::current_dir().map_err(Error::io)?;
            p.join(path)
        };
        let (tx, rx) = unbounded();
        let msg = EventLoopMsg::RemoveWatch(pb, tx);

        // we expect the event loop to live and reply => unwraps must not panic
        self.channel.send(msg).unwrap();
        self.waker.wake().unwrap();
        rx.recv().unwrap()
    }
}

impl Watcher for INotifyWatcher {
    /// Create a new watcher.
    fn new<F: EventHandler>(event_handler: F, config: Config) -> Result<Self> {
        Self::from_event_handler(Box::new(event_handler), config.follow_symlinks())
    }

    fn watch(&mut self, path: &Path, recursive_mode: RecursiveMode) -> Result<()> {
        self.watch_inner(path, recursive_mode)
    }

    fn unwatch(&mut self, path: &Path) -> Result<()> {
        self.unwatch_inner(path)
    }

    fn configure(&mut self, config: Config) -> Result<bool> {
        let (tx, rx) = bounded(1);
        self.channel.send(EventLoopMsg::Configure(config, tx))?;
        self.waker.wake()?;
        rx.recv()?
    }

    fn kind() -> crate::WatcherKind {
        crate::WatcherKind::Inotify
    }
}

impl Drop for INotifyWatcher {
    fn drop(&mut self) {
        // we expect the event loop to live => unwrap must not panic
        self.channel.send(EventLoopMsg::Shutdown).unwrap();
        self.waker.wake().unwrap();
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{atomic::AtomicBool, mpsc},
        thread::available_parallelism,
    };

    use super::*;

    #[test]
    fn inotify_watcher_is_send_and_sync() {
        fn check<T: Send + Sync>() {}
        check::<INotifyWatcher>();
    }

    #[test]
    fn native_error_type_on_missing_path() {
        let mut watcher = INotifyWatcher::new(|_| {}, Config::default()).unwrap();

        let result = watcher.watch(
            &PathBuf::from("/some/non/existant/path"),
            RecursiveMode::NonRecursive,
        );

        assert!(matches!(
            result,
            Err(Error {
                paths: _,
                kind: ErrorKind::PathNotFound
            })
        ))
    }

    /// Runs manually.
    ///
    /// * Save actual value of the limit: `MAX_USER_WATCHES=$(sysctl -n fs.inotify.max_user_watches)`
    /// * Run the test.
    /// * Set the limit to 0: `sudo sysctl fs.inotify.max_user_watches=0` while test is running
    /// * Wait for the test to complete
    /// * Restore the limit `sudo sysctl fs.inotify.max_user_watches=$MAX_USER_WATCHES`
    #[test]
    #[ignore = "requires changing sysctl fs.inotify.max_user_watches while test is running"]
    fn recursive_watch_calls_handler_if_creating_a_file_raises_max_files_watch() {
        use std::time::Duration;

        let tmpdir = tempfile::tempdir().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let (proc_changed_tx, proc_changed_rx) = std::sync::mpsc::channel();
        let proc_path = Path::new("/proc/sys/fs/inotify/max_user_watches");
        let mut watcher = INotifyWatcher::new(
            move |result: Result<Event>| match result {
                Ok(event) => {
                    if event.paths.first().is_some_and(|path| path == proc_path) {
                        proc_changed_tx.send(()).unwrap();
                    }
                }
                Err(e) => tx.send(e).unwrap(),
            },
            Config::default(),
        )
        .unwrap();

        watcher
            .watch(tmpdir.path(), RecursiveMode::Recursive)
            .unwrap();
        watcher
            .watch(proc_path, RecursiveMode::NonRecursive)
            .unwrap();

        // give the time to set the limit
        proc_changed_rx
            .recv_timeout(Duration::from_secs(30))
            .unwrap();

        let child_dir = tmpdir.path().join("child");
        std::fs::create_dir(child_dir).unwrap();

        let result = rx.recv_timeout(Duration::from_millis(500));

        assert!(
            matches!(
                &result,
                Ok(Error {
                    kind: ErrorKind::MaxFilesWatch,
                    paths: _,
                })
            ),
            "expected {:?}, found: {:#?}",
            ErrorKind::MaxFilesWatch,
            result
        );
    }

    /// https://github.com/notify-rs/notify/issues/678
    #[test]
    fn race_condition_on_unwatch_and_pending_events_with_deleted_descriptor() {
        let tmpdir = tempfile::tempdir().expect("tmpdir");
        let (tx, rx) = mpsc::channel();
        let mut inotify = INotifyWatcher::new(
            move |e: Result<Event>| {
                let e = match e {
                    Ok(e) if e.paths.is_empty() => e,
                    Ok(_) | Err(_) => return,
                };
                let _ = tx.send(e);
            },
            Config::default(),
        )
        .expect("inotify creation");

        let dir_path = tmpdir.path();
        let file_path = dir_path.join("foo");
        std::fs::File::create(&file_path).unwrap();

        let stop = Arc::new(AtomicBool::new(false));

        let handles: Vec<_> = (0..available_parallelism().unwrap().get().max(4))
            .map(|_| {
                let file_path = file_path.clone();
                let stop = stop.clone();
                thread::spawn(move || {
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        // Closing a file open for writing is reported, and
                        // opening one is not.
                        let file = std::fs::OpenOptions::new().write(true).open(&file_path);
                        drop(file.unwrap());
                    }
                })
            })
            .collect();

        let non_recursive = RecursiveMode::NonRecursive;
        for _ in 0..(handles.len() * 4) {
            inotify.watch(dir_path, non_recursive).unwrap();
            inotify.unwatch(dir_path).unwrap();
        }

        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        handles
            .into_iter()
            .for_each(|handle| handle.join().ok().unwrap_or_default());

        drop(inotify);

        let events: Vec<_> = rx.into_iter().map(|e| format!("{e:?}")).collect();

        const LOG_LEN: usize = 10;
        let events_len = events.len();
        assert!(
            events.is_empty(),
            "expected no events without path, but got {events_len}. first 10: {:#?}",
            &events[..LOG_LEN.min(events_len)]
        );
    }
}
