# Vendored dependency patches

Each directory here is one published crate release with a Norn patch applied,
wired in through `[patch.crates-io]` in the workspace manifest.

## `notify`

Patches the `notify` 8.2.0 release from crates.io. The patch adds
an event-history barrier for the FSEvents
backend, in `src/fsevent.rs` and inert on every platform except macOS;
stat-gated content hashing for the poll backend, in `src/poll.rs` and active
on every platform; poll scans that skip unavailable entries; and, for the
inotify backend, a table of watches of its own in `src/inotify/watched.rs`. The
poll and FSEvents backends also say when what they report is complete.

### FSEvents event-history barrier

The first capability is an event-history barrier for the FSEvents backend:

- `fsevent::current_event_id()` reads the per-host FSEvents event identifier.
- `FsEventWatcher::with_event_history(handler, since_when, history_done, delivery_ended)`
  creates a watcher whose stream replays every event recorded after
  `since_when` instead of starting at the moment the stream is created, and
  which calls `history_done` when that replay is complete.
- The `HistoryDone` sentinel reaches `history_done` instead of being discarded.
  It is a stream marker, not a filesystem event, so it never reaches the event
  handler.

Two refusals come with it, because the barrier makes them reachable:

- A `FSEventStreamCreate` that returns no stream is an error, where the release
  schedules the null pointer.
- A `FSEventStreamStart` that returns false is an error, and it reaches the
  caller: `commit`, `watch` and `unwatch` all report a non-empty path set whose
  stream did not start, where the release discards both the Boolean and the
  result of the call that reads it. Without this, a watcher that observes
  nothing is indistinguishable from a quiet filesystem until the barrier's
  deadline.

One deletion comes with it:

- Stream teardown no longer calls `FSEventsPurgeEventsForDeviceUpToEventId`.
  The release purges the device's event log to suppress callbacks for events
  still pending on a stopped stream. That log is what the barrier replays
  from, so purging it lets one subscription's teardown discard the interval
  another subscription in the same process is replaying.

`norn-fs` needs these to publish watcher readiness only after coverage is
provably continuous from before its edges were installed. The release exposes
no event identifier and drops the sentinel, so the boundary is unobservable
through its public API.

### Stat-gated poll hashing

The second capability bounds what a poll tick reads. With content comparison
enabled, the release reads and hashes every watched file on every tick, and
compares modification times only to the whole second. The patch changes that:

- Each tick compares size, modification time, change time and inode, the last
  two on Unix only, at full timestamp precision.
- Content is read only for an entry whose stat changed, that is new or that
  changed a moment ago. Any other entry keeps its previous hash, so a tick over
  an unchanged tree reads no file content.
- File times move in steps, so a second write of the same length within one
  step leaves the stat as the tick saw it. An entry whose change time is within
  two seconds of the clock is therefore read on every tick until one tick began
  100 milliseconds after its stat was first seen, or two seconds after where
  the change time holds whole seconds. That is one more read for each change at
  the usual tick, and none after.
- A stat change is reported even where the content hash is unchanged.
- `PollWatcher::content_reads()`, hidden from the documentation, counts the
  content hashes the watcher has attempted, initial scans included.
- `PollWatcher::scans()`, hidden from the documentation, counts the scans the
  poll loop has finished, the one it makes as it starts included. A test waits
  for that one before it counts ticks.

`norn-fs` needs this so a polled vault costs stat calls per tick, not its
whole size in reads. The release has no stat gate on its content comparison
and no way to observe how much content a tick read.

One rewrite still goes unseen: one that keeps the length, inode and change time
of an entry that is no longer recent. A writer can set the modification time
back, but on Unix not the change time. It takes a clock that was set back, a file
server whose clock is more than two seconds behind, or a filesystem that keeps
no change time of its own, such as FAT, with the modification time set back.

### The end of a scan and of a delivery

An event says nothing of the others still to come. A caller that has to know
that every change made so far has reached its handler needs an end to wait for:

- `PollWatcher::with_scan_end(handler, config, scan_ended)` calls `scan_ended`
  after each scan of the poll loop, with the instant the scan began. A scan
  visits its watched paths, and reports the removals it finds, in the order of a
  hash map, so no single event marks the end.
- The `delivery_ended` argument of `with_event_history` is called after the last
  event of each FSEvents delivery. FSEvents reports a path that changed twice
  once, at its later change. So an event can follow one of a change that was made
  after the first.

inotify queues its events in the order of the changes, and needs no such end.

`norn-fs` needs these to say that a note saved before a write was sent has been
counted.

### Poll scans skip vanished entries

A poll scan lists each directory and then reads each listed entry's metadata.
The release reports every failure on the way as an error event, so an entry
removed between the two reads, such as an editor's temporary file, is an
error, and so is a dangling link when links are followed. The patch skips an
entry below the watched root whose read fails with `NotFound`; the next scan
that does not find a path it held reports the removal. A watched root that is
gone is still reported as an error.

`norn-fs` needs this because a backend error is terminal to a subscription,
so one file deleted in the middle of a tick would end coverage of the vault.

### Denied poll entries withhold only their own coverage

Poll scans in `src/poll.rs` also skip denied entries below the watched root.
On Unix, other per-path I/O failures follow the same rule. Process-resource
errors (`EMFILE`, `ENFILE`, `ENOMEM`, `ENOBUFS`, `EINTR`) remain backend errors.
A denied directory's own stat stays in the scan, so restoring its mode reports a
metadata change. Root scan failures remain backend errors on every platform.

`norn-fs` needs this so one denied directory leaves its subscription live. The
filesystem walk accounts for the unreadable subtree.

### The inotify watch table

The release keeps two maps, from paths to watches and back, and changes them as
each event says: a removal drops a name, a creation adds one. The kernel
identifies a watch by its directory, not by a name, and an event can be handled
long after the change. So the maps come apart from the tree. The patch replaces
both with one table, in `src/inotify/watched.rs`. That file states what holds of
the table and how. In short:

- **Once every queued event has been handled, each readable directory in a
  watched tree has exactly one watch, under the name it has now, and nothing
  else has one.** This includes directories that exchanged their names, that
  were removed and made again, or that moved out of the tree.
- An event says where to look. The table then follows what stands there now.
- The table is brought up to date with an event before the event is handed on. A
  handler that reads a new directory when it is told of it misses nothing made
  there later. The release watches the directory only after that.
- The table is a tree, so dropping a directory costs what is below it. The
  release compares every watched path with each path it removes.

Five behaviours come with it:

- **Overflow.** The release reports a rescan and goes on, and a directory made
  or moved among the lost events is never watched. The patch first walks every
  recursively watched tree: it drops what has left and watches what stands. What
  has left makes room under the inotify limit for what is new.
- **Denied directories.** A directory below the root that cannot be read is
  passed over, and its readable siblings are watched. The change of mode that
  restores access is reported, and the directory is watched again with what is
  below it. A root that cannot be watched still refuses installation. A resource
  that ran out, as listed above, and the inotify limit (`ENOSPC`, reported as
  `MaxFilesWatch`) are errors, delivered right after the event that met them.
- **A tree out of reach.** A directory is looked at by its path, so a change of
  mode above the watched root can hide a new directory from the table, and no
  event says when that ends. The watches the table has stay. The tree is tried
  again at its next event, before that event is handed on, and once a second
  without one. A rescan is reported when it is read again, and before each event
  until then. A rescan is also reported when a change of the root's own mode lets
  something below it be read, since that event names only the root. A directory
  inside the tree that denies itself needs neither: its parent has the event.
- **Unmounted volumes.** The directory a volume was mounted on is watched again
  when the volume goes, and is reported as removed. The release leaves it
  unwatched. A volume being mounted has no inotify event, so nothing says that
  its directories are to be watched. The walk after an overflow finds them.
- **Opens are not asked for.** The release asks for an event each time a file or
  directory is opened, two for each directory a walk reads. In a tree with more
  than half as many directories as the queue holds events, each walk after an
  overflow would overflow the queue again without end. So `Access(Open)` is no
  longer reported on Linux. `norn-fs` discarded it.

`INotifyWatcher::watches()`, hidden from the documentation, answers the inotify
descriptor and the table, so that a test can hold the table against the kernel's
own list in `/proc/self/fdinfo`.

`norn-fs` needs all of this because a note in a directory with no watch stays out
of the index until the next full pass over the vault, and because its count of
the notes saved before a write rests on every note being reported.

### Removal

Delete this directory and the `[patch.crates-io]` entry when a published
`notify` release carries equivalents of all these changes.
Where a release carries only some of them, keep the patch and
drop the changes that release made redundant.

## `serde_yaml`

Patches the `serde_yaml` 0.9.34+deprecated release from crates.io, the last one
published. The version is unchanged.

### An anchor id counts anchored nodes, not anchor names

The release gives each anchored node an id taken from the number of anchor names
seen so far. A document that reuses a name does not raise that number, so the
next new anchor takes the id of the node that reused the name and replaces it as
the alias target. In this block the release reads `c` as 3:

```yaml
a: &x 1
b: &x 2
c: *x
d: &y 3
```

YAML 1.2.2 section 7.1 reads it as 2: an alias refers to the most recent node
with its anchor. The patch takes each id from the number of anchored nodes, in
`src/loader.rs`, for scalars, sequences and mappings.

`norn-text` needs this to read frontmatter and `norn-config` to read a vault
schema. Reused anchor names are valid YAML that Obsidian accepts, so refusing
them is not an alternative.

### Lints

`src/number.rs` uses `i64::MAX` for both signed integer range checks because
Rust deprecated `i64::max_value()` in 1.99.0.

`Cargo.toml` also allows `dangerous_implicit_autorefs` and
`mismatched_lifetime_syntaxes`. Cargo caps the lints of a registry dependency
and caps none of a path package's. The release does not build on the pinned
toolchain without the first, and warns under the second. Neither allowance
changes the compiled code.

### Removal

Delete this directory, the `[patch.crates-io]` entry and the `exclude` entry
when Norn reads YAML with a release that carries an equivalent of this change.
