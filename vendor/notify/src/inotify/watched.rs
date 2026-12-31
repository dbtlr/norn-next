//! The directories an inotify watcher has watches on.
//!
//! # What holds
//!
//! **Once every queued event has been handled, each readable directory that
//! stands in a watched tree has exactly one watch, under the name it has now.
//! No directory outside the trees has one, and no name that has left stays.** A
//! tree that is out of reach is the exception, until it is read again (below).
//! The table is brought up to date with an event before the event is handed on.
//! So a handler that reads a directory when it is told of it misses nothing made
//! there later.
//!
//! # How
//!
//! The table is a tree, as the directories are: a node for each watch, with the
//! name it has in its parent and the nodes below it. Dropping a directory drops
//! what is below it and touches nothing else, so it costs what was dropped,
//! however many others are watched. A node's path is read off its parents.
//!
//! **An event says where to look, never what happened.** It can be handled long
//! after the change, when other changes have followed. So [`Watched::look`]
//! opens the name the event gives and makes the table agree with what stands
//! there now. A late report of a removal then finds the directory that has been
//! made there since, and keeps its watch.
//!
//! **A directory is watched and listed through one open handle**, since its path
//! can lead elsewhere from one call to the next. It is watched first: what is
//! made after the listing has an event to come, and what was made before is in
//! it.
//!
//! **Only the kernel says which directory is which.** An inotify descriptor names
//! a directory and not a path, and adding a watch answers with the descriptor the
//! directory has already. That is how the table knows a directory again. Its
//! inode number is no help: a new directory gets that of one deleted a moment
//! ago.
//!
//! **What cannot be read is marked, and read later.** A node is `lost` where its
//! path leads elsewhere, its directory denies itself, or it holds one that the
//! table still has above it. The mark is on every directory above too, so whoever
//! comes to one of them finds what is marked below. A node is `barred` where its
//! names can be listed and not followed. Who comes depends on what is in the way:
//!
//! - **Something in the tree** has moved or changed its mode, and its event is
//!   still to come. That event reads what is marked below what it names. A volume
//!   mounted in the tree is the exception: nothing tells of it, so what it hid
//!   when an event was handled can stay unwatched after it has gone.
//! - **Something above the tree** has no event here. The tree is `cut_off`, which
//!   is a debt: until it can be opened again and what is marked in it is read,
//!   the table can be short of directories. This is tried at every event of a
//!   directory in the table, before the event is handed on, and once a second
//!   without one. The two are told apart by going on from the root held open,
//!   which takes `/proc`. Without it, what passes in between can be mistaken.
//!
//! # What a dropped watch can hide
//!
//! The kernel's queue can hold events of a directory whose watch is dropped, and
//! they are passed over. **Whatever is dropped is therefore below a path that a
//! report names afterwards**, and whoever reads what stands there then misses
//! nothing:
//!
//! - One that was removed, moved, exchanged, or lost to an unmount is dropped by
//!   an event that names it or a directory above it. Where it stands elsewhere
//!   in the trees, the event of its arrival there is still to come. One that has
//!   left the trees has nothing more to tell.
//! - One that is denied is dropped by the event of a directory at or above it.
//!   The event of the mode that lets it be read names that directory again.
//! - One that gives its watch up at the inotify limit does so for the directory
//!   that has taken its name.
//! - A directory that cannot be opened by its path, when an event says to look at
//!   a name in it, loses only what it has at that name. **The others below it keep
//!   their watches**, since no report would name them.
//! - After an overflow, after paying a debt, and after reading a root again for
//!   its own change of mode, the caller is told to read everything. So it is at
//!   each event while a debt stands.

use super::{Error, ErrorKind, EventTarget, Result, inotify_sys};
use crate::{
    Event, EventHandler, RecursiveMode, WatchedPath,
    event::{EventKind, Flag, RemoveKind},
};
use inotify_sys::EventMask;
use inotify_sys::{Inotify, WatchDescriptor, WatchMask};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How many directories of one path a walk holds open. One that goes deeper
/// opens the others again on its way back.
const HELD_OPEN: usize = 8;

/// What is asked of every watch.
///
/// Not `OPEN`: reading a tree would then fill the queue, and a walk made because
/// the queue overflowed would overflow it again.
fn changes() -> WatchMask {
    WatchMask::ATTRIB
        | WatchMask::CREATE
        | WatchMask::DELETE
        | WatchMask::CLOSE_WRITE
        | WatchMask::MODIFY
        | WatchMask::MOVED_FROM
        | WatchMask::MOVED_TO
        // A directory watched already keeps what else was asked of it.
        | WatchMask::MASK_ADD
}

/// Where a node stands.
#[derive(PartialEq)]
enum At {
    /// At the path the caller asked for.
    Asked(PathBuf),
    /// Under this name in this directory.
    In(WatchDescriptor, OsString),
}

struct Node {
    at: At,
    below: HashMap<OsString, WatchDescriptor>,
    recursive: bool,
    is_dir: bool,
    lost: bool,
    barred: bool,
}

impl Node {
    fn new(at: At, is_dir: bool, recursive: bool) -> Self {
        Node {
            at,
            below: HashMap::new(),
            recursive,
            is_dir,
            lost: false,
            barred: false,
        }
    }

    fn is_to_be_read(&self) -> bool {
        self.lost || self.barred
    }
}

/// A file or directory held open to be looked at, which needs no permission to
/// read it.
struct Opened(File);

impl Opened {
    fn new(path: &Path, flags: libc::c_int) -> io::Result<Self> {
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_CLOEXEC | flags)
            .open(path)
            .map(Opened)
    }
}

/// A directory whose entries a walk is going through.
struct Visit {
    at: WatchDescriptor,
    /// `None` where it was closed to hold few open.
    directory: Option<Opened>,
    names: std::vec::IntoIter<OsString>,
}

pub(super) struct Watched {
    nodes: HashMap<WatchDescriptor, Node>,
    /// The paths the caller asked for. One whose directory has gone may stay.
    asked: HashMap<PathBuf, WatchDescriptor>,
    /// The trees that could not be opened when something in them was to be read.
    cut_off: HashSet<WatchDescriptor>,
    follow_links: bool,
    /// Whether an open file has a name of its own, which it lacks on a system
    /// without `/proc`.
    by_handle: bool,
}

/// A failed path may be left uncovered; exhausted process resources may not.
fn is_path_io_error(error: &std::io::Error) -> bool {
    !matches!(
        error.raw_os_error(),
        Some(libc::EMFILE | libc::ENFILE | libc::ENOMEM | libc::ENOBUFS | libc::EINTR)
    )
}

/// Tell `handler` to read everything again, and how the table was brought up to
/// date for that.
fn tell_rescan(handler: &mut dyn EventHandler, looked: Result<()>) {
    handler.handle_event(Ok(Event::new(EventKind::Other).set_flag(Flag::Rescan)));
    if let Err(error) = looked {
        handler.handle_event(Err(error));
    }
}

impl Watched {
    pub(super) fn roots(&self) -> Vec<WatchedPath> {
        self.asked
            .iter()
            .map(|(path, at)| {
                let mode = if self.nodes.get(at).is_some_and(|node| node.recursive) {
                    RecursiveMode::Recursive
                } else {
                    RecursiveMode::NonRecursive
                };
                WatchedPath::new(path.clone(), mode)
            })
            .collect()
    }

    pub(super) fn retry_after(&self) -> Option<Duration> {
        self.is_cut_off().then_some(Duration::from_secs(1))
    }

    pub(super) fn retry(&mut self, inotify: &Inotify, handler: &mut dyn EventHandler) {
        match self.look_where_cut_off(inotify) {
            Ok(false) => {}
            looked => tell_rescan(handler, looked.map(drop)),
        }
    }

    /// Capture the name from the table, then reconcile it before translation.
    /// A resource failure follows the event whose coverage could not be installed.
    pub(super) fn prepare(
        &mut self,
        inotify: &Inotify,
        event: &inotify_sys::Event<&OsStr>,
        handler: &mut dyn EventHandler,
    ) -> Option<(EventTarget, Result<()>)> {
        let at = &event.wd;
        if event.mask.contains(EventMask::Q_OVERFLOW) {
            tell_rescan(handler, self.look_everywhere(inotify));
            return None;
        }
        if self.is_cut_off() && self.nodes.contains_key(at) {
            // A handler can take the next event as proof that it has seen
            // everything before it. Report uncertainty even if still cut off.
            tell_rescan(handler, self.look_where_cut_off(inotify).map(drop));
        }
        let mut path = self.path(at)?;
        if let Some(name) = event.name {
            path.push(name);
        }
        if event.mask.contains(EventMask::IGNORED) {
            self.dropped(inotify, at);
            return None;
        }
        if event
            .mask
            .intersects(EventMask::UNMOUNT | EventMask::DELETE_SELF)
        {
            let kind = if self.is_dir(at) {
                RemoveKind::Folder
            } else {
                RemoveKind::File
            };
            let coverage = if event.mask.contains(EventMask::UNMOUNT) {
                self.unmounted(inotify, at)
            } else {
                Ok(())
            };
            handler.handle_event(Ok(Event::new(EventKind::Remove(kind)).add_path(path)));
            if let Err(error) = coverage {
                handler.handle_event(Err(error));
            }
            return None;
        }
        let coverage = match event.name {
            Some(name)
                if event.mask.contains(EventMask::ISDIR)
                    && (!event.mask.contains(EventMask::ATTRIB) || self.is_unread(at, name)) =>
            {
                self.look(inotify, at, name)
            }
            None if event.mask.contains(EventMask::ATTRIB) => {
                // The event names the root alone, not what we found below it.
                self.look_again(inotify, at).map(|recovered| {
                    if recovered {
                        tell_rescan(handler, Ok(()));
                    }
                })
            }
            _ => Ok(()),
        };
        Some((
            EventTarget {
                event_path: Some(path.clone()),
                path,
                user_watch: None,
                reports_subdirectories: false,
                requested: true,
                user_data: None,
            },
            coverage,
        ))
    }

    pub(super) fn new(follow_links: bool) -> Self {
        Watched {
            nodes: HashMap::new(),
            asked: HashMap::new(),
            cut_off: HashSet::new(),
            follow_links,
            by_handle: Path::new("/proc/self/fd").is_dir(),
        }
    }

    /// The path `at` has now, as far as the events handled so far tell.
    pub(super) fn path(&self, at: &WatchDescriptor) -> Option<PathBuf> {
        let (_, root, names) = self.place(at)?;
        let mut path = root.to_owned();
        path.extend(names.iter().rev());
        Some(path)
    }

    /// The root of the tree `at` is in, the path of that root, and the names that
    /// lead from there to `at`, the last one first.
    fn place<'a>(
        &'a self,
        mut at: &'a WatchDescriptor,
    ) -> Option<(&'a WatchDescriptor, &'a Path, Vec<&'a OsString>)> {
        let mut names = Vec::new();
        loop {
            match &self.nodes.get(at)?.at {
                At::Asked(path) => return Some((at, path, names)),
                At::In(parent, name) => {
                    names.push(name);
                    at = parent;
                }
            }
        }
    }

    pub(super) fn is_dir(&self, at: &WatchDescriptor) -> bool {
        self.nodes.get(at).map_or(false, |node| node.is_dir)
    }

    /// The number and the path of every watch.
    pub(super) fn all(&self) -> Vec<(i32, PathBuf)> {
        self.nodes
            .keys()
            .filter_map(|at| Some((at.get_watch_descriptor_id(), self.path(at)?)))
            .collect()
    }

    /// Watch `path`, and with `recursive` every directory below it.
    pub(super) fn ask(&mut self, inotify: &Inotify, path: PathBuf, recursive: bool) -> Result<()> {
        let refused = |error| refused(error, &path);
        let opened = Opened::new(&path, 0).map_err(refused)?;
        let is_dir = opened.0.metadata().map_err(refused)?.is_dir();
        let own = WatchMask::DELETE_SELF | WatchMask::MOVE_SELF;
        let at = self.add(inotify, &opened, &path, own).map_err(refused)?;
        if let Some(before) = self.asked.insert(path.clone(), at.clone()) {
            if before != at && self.is_asked_as(&before, &path) {
                self.forget(inotify, &before);
            }
        }
        let place = At::Asked(path.clone());
        let node = self
            .nodes
            .entry(at.clone())
            .or_insert_with(|| Node::new(place, is_dir, false));
        if let At::Asked(first) = &mut node.at {
            first.clone_from(&path);
        }
        if !recursive || !node.is_dir || node.recursive {
            return Ok(());
        }
        node.recursive = true;
        let watched = self.walk(inotify, at.clone(), opened, false);
        if watched.is_err() {
            self.asked.remove(&path);
            self.forget(inotify, &at);
        }
        watched
    }

    /// Give up the watch the caller asked for at `path`. One that a tree above
    /// it needs stays.
    pub(super) fn unask(&mut self, inotify: &Inotify, path: &Path) -> Result<()> {
        let at = self
            .asked
            .remove(path)
            .ok_or_else(|| Error::watch_not_found().add_path(path.to_owned()))?;
        if self.is_asked_as(&at, path) {
            self.forget(inotify, &at);
        }
        Ok(())
    }

    fn is_asked_as(&self, at: &WatchDescriptor, path: &Path) -> bool {
        matches!(self.nodes.get(at), Some(Node { at: At::Asked(asked), .. }) if asked == path)
    }

    /// Make the table agree with what stands at `name` in `parent`, where an
    /// event says that something happened.
    pub(super) fn look(
        &mut self,
        inotify: &Inotify,
        parent: &WatchDescriptor,
        name: &OsStr,
    ) -> Result<()> {
        if !self.nodes.get(parent).map_or(false, |node| node.recursive) {
            return Ok(());
        }
        let Some(directory) = self.reach(inotify, parent)? else {
            // What stands at the name is not known, and its event is this one.
            let known = self.nodes.get(parent).and_then(|node| node.below.get(name));
            if let Some(known) = known.cloned() {
                self.forget(inotify, &known);
            }
            return Ok(());
        };
        match self.settle(inotify, parent, &directory, name, false)? {
            Some((at, found)) => self.walk(inotify, at, found, false),
            None => Ok(()),
        }
    }

    /// Whether a change of mode at `name` can let more be read than before.
    pub(super) fn is_unread(&self, parent: &WatchDescriptor, name: &OsStr) -> bool {
        let known = self.nodes.get(parent).and_then(|node| node.below.get(name));
        known.map_or(true, |at| self.nodes[at].is_to_be_read())
    }

    /// Read a directory the caller asked for again, where an event of its own
    /// says that this can succeed now, and answer whether it did. For any other
    /// its parent has that event.
    pub(super) fn look_again(&mut self, inotify: &Inotify, at: &WatchDescriptor) -> Result<bool> {
        let is_due = matches!(self.nodes.get(at), Some(node)
            if node.recursive && node.is_to_be_read() && matches!(node.at, At::Asked(_)));
        if !is_due {
            return Ok(false);
        }
        let Some(directory) = self.reach(inotify, at)? else {
            return Ok(false);
        };
        self.walk(inotify, at.clone(), directory, false)?;
        Ok(true)
    }

    /// Whether directories can be missing here with no event to come for them.
    pub(super) fn is_cut_off(&self) -> bool {
        !self.cut_off.is_empty()
    }

    /// Read what is marked in each tree that was cut off and can be opened again.
    /// Answers whether there was one.
    pub(super) fn look_where_cut_off(&mut self, inotify: &Inotify) -> Result<bool> {
        let mut any = false;
        for at in self.cut_off.clone() {
            if let Some(directory) = self.reach(inotify, &at)? {
                self.cut_off.remove(&at);
                any = true;
                self.walk(inotify, at, directory, false)?;
            }
        }
        Ok(any)
    }

    /// The kernel has dropped the watch `at`, whose directory is gone. Its parent
    /// has an event of that, by which its name is looked at.
    pub(super) fn dropped(&mut self, inotify: &Inotify, at: &WatchDescriptor) {
        self.forget(inotify, at);
    }

    /// The volume `at` is on was unmounted, of which its parent has no event. The
    /// directory it was mounted on stands there again.
    pub(super) fn unmounted(&mut self, inotify: &Inotify, at: &WatchDescriptor) -> Result<()> {
        let place = match self.nodes.get(at) {
            Some(Node {
                at: At::In(parent, name),
                ..
            }) => Some((parent.clone(), name.clone())),
            _ => None,
        };
        self.forget(inotify, at);
        match place {
            Some((parent, name)) => self.look(inotify, &parent, &name),
            None => Ok(()),
        }
    }

    /// Make the whole table agree with what stands now, where events were lost.
    pub(super) fn look_everywhere(&mut self, inotify: &Inotify) -> Result<()> {
        let trees: Vec<_> = self.asked.values().cloned().collect();
        for at in trees {
            if !self.nodes.get(&at).map_or(false, |node| node.recursive) {
                continue;
            }
            match self.reach(inotify, &at)? {
                Some(directory) => {
                    self.cut_off.remove(&at);
                    self.walk(inotify, at, directory, true)?;
                }
                // Any of them can have left. All are found again later.
                None => self.forget_below(inotify, &at),
            }
        }
        Ok(())
    }

    /// Make the table agree with what stands below `at`, whose own watch stands
    /// and which is open as `directory`.
    ///
    /// A directory below that the table has already is right as it is, unless it
    /// is marked. With `everything`, those are gone through too.
    fn walk(
        &mut self,
        inotify: &Inotify,
        at: WatchDescriptor,
        directory: Opened,
        everything: bool,
    ) -> Result<()> {
        let mut no_room = Vec::new();
        let mut visits = vec![self.visit(inotify, at, directory)?];
        while let Some(visit) = visits.last_mut() {
            let Some(name) = visit.names.next() else {
                visits.pop();
                continue;
            };
            if visit.directory.is_none() {
                visit.directory = self.reach(inotify, &visit.at)?;
            }
            let Some(directory) = &visit.directory else {
                self.forget_below(inotify, &visit.at);
                visits.pop();
                continue;
            };
            match self.settle(inotify, &visit.at, directory, &name, everything) {
                Ok(None) => {}
                Ok(Some((at, found))) => {
                    visits.push(self.visit(inotify, at, found)?);
                    if let Some(far) = visits.len().checked_sub(HELD_OPEN + 1) {
                        visits[far].directory = None;
                    }
                }
                // Some that have left can still hold a watch.
                Err(error) if everything && matches!(error.kind, ErrorKind::MaxFilesWatch) => {
                    no_room.push((visit.at.clone(), name));
                }
                Err(error) => return Err(error),
            }
        }
        for (at, name) in no_room {
            self.look(inotify, &at, &name)?;
        }
        Ok(())
    }

    /// List `at`, and drop what the table has below it that is not there.
    fn visit(
        &mut self,
        inotify: &Inotify,
        at: WatchDescriptor,
        directory: Opened,
    ) -> Result<Visit> {
        let names = match self.list(&directory, &at) {
            Ok(names) => names,
            // It has denied itself since its watch was made.
            Err(error) if is_path_io_error(&error) => {
                self.forget_below(inotify, &at);
                self.lose(&at);
                return Ok(Visit {
                    at,
                    directory: None,
                    names: Vec::new().into_iter(),
                });
            }
            Err(error) => return Err(Error::io(error)),
        };
        let node = self.nodes.get_mut(&at).expect("a visited node stands");
        node.lost = false;
        node.barred = false;
        let stand: HashSet<&OsString> = names.iter().collect();
        let below = node.below.iter();
        let left: Vec<_> = below
            .filter(|(name, _)| !stand.contains(name))
            .map(|(_, at)| at.clone())
            .collect();
        for at in left {
            self.forget(inotify, &at);
        }
        Ok(Visit {
            at,
            directory: Some(directory),
            names: names.into_iter(),
        })
    }

    /// The names in `directory` that can be directories.
    fn list(&self, directory: &Opened, at: &WatchDescriptor) -> io::Result<Vec<OsString>> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(self.name_of(directory, || self.path(at)))? {
            let entry = entry?;
            let can_be = entry.file_type().map_or(true, |kind| {
                kind.is_dir() || (self.follow_links && kind.is_symlink())
            });
            if can_be {
                names.push(entry.file_name());
            }
        }
        Ok(names)
    }

    /// Make the table agree with what stands at `name` in `parent`, which is open
    /// as `directory`. Answers a directory whose entries are still to be read.
    fn settle(
        &mut self,
        inotify: &Inotify,
        parent: &WatchDescriptor,
        directory: &Opened,
        name: &OsStr,
        everything: bool,
    ) -> Result<Option<(WatchDescriptor, Opened)>> {
        let mut known = self.nodes[parent].below.get(name).cloned();
        let path = self.name_of(directory, || self.path(parent)).join(name);
        let links = if self.follow_links {
            0
        } else {
            libc::O_NOFOLLOW
        };
        let found = match Opened::new(&path, libc::O_DIRECTORY | links) {
            Ok(found) => Some(found),
            Err(error) if is_path_io_error(&error) => {
                if error.kind() == io::ErrorKind::PermissionDenied {
                    self.bar(parent);
                }
                None
            }
            Err(error) => return Err(Error::io(error)),
        };
        let mut added = found
            .as_ref()
            .map_or(Ok(None), |found| self.add_found(inotify, found, &path));
        if matches!(&added, Err(error) if matches!(error.kind, ErrorKind::MaxFilesWatch)) {
            // The directory that stood here before can hold the last watch.
            if let (Some(known), Some(found)) = (known.take(), &found) {
                self.forget(inotify, &known);
                added = self.add_found(inotify, found, &path);
            }
        }
        let at = added?;
        // One that cannot be read has no watch. Its parent has the event of its
        // next change of mode.
        let (Some(at), Some(found)) = (at, found) else {
            if let Some(known) = known {
                self.forget(inotify, &known);
            }
            return Ok(None);
        };
        if known.as_ref() == Some(&at) {
            let is_due = everything || self.nodes[&at].is_to_be_read();
            return Ok(is_due.then_some((at, found)));
        }
        // A link or a mount can lead back up. Or one on the way down to `parent`
        // has moved, and the table has yet to hear of it. The directory found has
        // no event of its own where it came before `parent` had a watch. So those
        // on the way are marked, and whoever hears of the one that moved comes
        // down to it.
        let leads_up = self.is_at_or_above(&at, parent);
        if !leads_up {
            // Where it was elsewhere in the tree, it brings what is below it
            // along. It can have been below the one that stood here.
            self.take_from_parent(&at);
        }
        if let Some(known) = known {
            self.forget(inotify, &known);
        }
        if leads_up {
            self.lose(parent);
            return Ok(None);
        }
        let place = At::In(parent.clone(), name.to_owned());
        let is_due = match self.nodes.get_mut(&at) {
            Some(node) => {
                node.at = place;
                // The caller can have asked for it by itself.
                let is_new_to_trees = !std::mem::replace(&mut node.recursive, true);
                is_new_to_trees || everything || node.is_to_be_read()
            }
            None => {
                self.nodes.insert(at.clone(), Node::new(place, true, true));
                true
            }
        };
        let parent = self.nodes.get_mut(parent).expect("the parent stands");
        parent.below.insert(name.to_owned(), at.clone());
        Ok(is_due.then_some((at, found)))
    }

    fn take_from_parent(&mut self, at: &WatchDescriptor) {
        let Some(Node {
            at: At::In(parent, name),
            ..
        }) = self.nodes.get(at)
        else {
            return;
        };
        let (parent, name) = (parent.clone(), name.clone());
        if let Some(parent) = self.nodes.get_mut(&parent) {
            parent.below.remove(&name);
        }
    }

    /// Drop `at` and everything below it, here and in the kernel.
    fn forget(&mut self, inotify: &Inotify, at: &WatchDescriptor) {
        self.take_from_parent(at);
        self.cut_off.remove(at);
        let mut leaving = vec![at.clone()];
        while let Some(at) = leaving.pop() {
            if let Some(node) = self.nodes.remove(&at) {
                leaving.extend(node.below.into_values());
                // The kernel has dropped the watch of a deleted directory, and
                // refuses this.
                let _ = inotify.watches().remove(at);
            }
        }
    }

    fn bar(&mut self, at: &WatchDescriptor) {
        if let Some(node) = self.nodes.get_mut(at) {
            node.barred = true;
        }
    }

    fn forget_below(&mut self, inotify: &Inotify, at: &WatchDescriptor) {
        let below = self.nodes.get(at).map(|node| node.below.values().cloned());
        for below in below.into_iter().flatten().collect::<Vec<_>>() {
            self.forget(inotify, &below);
        }
    }

    /// `at` cannot be opened by its path, or not read whole. Mark it and all above it.
    fn lose(&mut self, at: &WatchDescriptor) {
        let mut next = Some(at.clone());
        while let Some(node) = next.as_ref().and_then(|at| self.nodes.get_mut(at)) {
            // Those above a marked one are marked. A walk that is at `at` has
            // taken the marks above it away.
            if std::mem::replace(&mut node.lost, true) && next.as_ref() != Some(at) {
                break;
            }
            next = match &node.at {
                At::In(parent, _) => Some(parent.clone()),
                At::Asked(_) => None,
            };
        }
    }

    fn is_at_or_above(&self, above: &WatchDescriptor, at: &WatchDescriptor) -> bool {
        let mut at = at;
        loop {
            if at == above {
                return true;
            }
            match self.nodes.get(at).map(|node| &node.at) {
                Some(At::In(parent, _)) => at = parent,
                _ => return false,
            }
        }
    }

    /// `at`, opened, or `None` where that fails now. Then `at` is marked, and its
    /// tree is cut off unless an event in the tree is to come for it.
    fn reach(&mut self, inotify: &Inotify, at: &WatchDescriptor) -> Result<Option<Opened>> {
        let Some(path) = self.path(at) else {
            return Ok(None);
        };
        if let Some(opened) = self.open(inotify, at, path)? {
            return Ok(Some(opened));
        }
        // The path as a whole does not say what was in the way. From the root,
        // held open, it can only be something in the tree.
        let Some((root, path, names)) = self.place(at) else {
            return Ok(None);
        };
        match self.open(inotify, root, path.to_owned())? {
            Some(directory) if root == at => return Ok(Some(directory)),
            Some(directory) => {
                let mut path = self.name_of(&directory, || Some(path.to_owned()));
                path.extend(names.iter().rev());
                if let Some(opened) = self.open(inotify, at, path)? {
                    return Ok(Some(opened));
                }
            }
            None => {
                let root = root.clone();
                self.cut_off.insert(root);
            }
        }
        self.lose(at);
        Ok(None)
    }

    /// `at`, opened by `path`, or `None` where that leads elsewhere now or its
    /// directory cannot be read.
    fn open(
        &self,
        inotify: &Inotify,
        at: &WatchDescriptor,
        path: PathBuf,
    ) -> Result<Option<Opened>> {
        let opened = match Opened::new(&path, 0) {
            Ok(opened) => opened,
            Err(error) if is_path_io_error(&error) => return Ok(None),
            Err(error) => return Err(Error::io(error).add_path(path)),
        };
        // Its own watch answers, or this is another directory.
        match self.add_found(inotify, &opened, &path) {
            Ok(Some(found)) if found == *at => Ok(Some(opened)),
            Ok(Some(other)) => {
                if !self.nodes.contains_key(&other) {
                    let _ = inotify.watches().remove(other);
                }
                Ok(None)
            }
            Ok(None) => Ok(None),
            Err(error) if matches!(error.kind, ErrorKind::MaxFilesWatch) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Watch `found`, or answer `None` where it cannot be read.
    fn add_found(
        &self,
        inotify: &Inotify,
        found: &Opened,
        path: &Path,
    ) -> Result<Option<WatchDescriptor>> {
        match self.add(inotify, found, path, WatchMask::empty()) {
            Ok(at) => Ok(Some(at)),
            Err(error) if is_path_io_error(&error) && !is_no_room(&error) => Ok(None),
            Err(error) => Err(refused(error, path)),
        }
    }

    fn add(
        &self,
        inotify: &Inotify,
        opened: &Opened,
        path: &Path,
        more: WatchMask,
    ) -> io::Result<WatchDescriptor> {
        let name = self.name_of(opened, || Some(path.to_owned()));
        inotify.watches().add(name, changes() | more)
    }

    /// A name that leads to `opened` and nowhere else, or its `path` where the
    /// system has none.
    fn name_of(&self, opened: &Opened, path: impl FnOnce() -> Option<PathBuf>) -> PathBuf {
        if self.by_handle {
            PathBuf::from(format!("/proc/self/fd/{}", opened.0.as_raw_fd()))
        } else {
            path().unwrap_or_default()
        }
    }
}

fn is_no_room(error: &io::Error) -> bool {
    error.raw_os_error() == Some(libc::ENOSPC)
}

fn refused(error: io::Error, path: &Path) -> Error {
    if is_no_room(&error) {
        // do not report inotify limits as "no more space" on linux #266
        Error::new(ErrorKind::MaxFilesWatch)
    } else if error.kind() == io::ErrorKind::NotFound {
        Error::new(ErrorKind::PathNotFound)
    } else {
        Error::io(error)
    }
    .add_path(path.to_owned())
}
