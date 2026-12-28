# Audit history

Norn keeps a history of the changes it makes to each vault. The history says
what Norn set out to change, when, and what came of it. It answers for Norn's
own writes only. An edit made in an editor or by a sync service is never
recorded as Norn's.

Nothing can rebuild this history. The vault holds what the files are now, not
how they got there. So the rules here differ from those for the index: an audit
history is never discarded, replaced or repaired without an explicit approval.

## What is recorded

A **change record** describes one request to change a vault that reached the
applier with a complete plan: a direct command, an approved plan, a repair or a
change to a control file. A preview, a declined prompt, a read and a request
refused before it had a plan leave no record. A write that carries an
[approval](approvals.md) is a change once its plan matches that approval. One
refused before that leaves no record, as a preview leaves none.

Each record holds:

- a random record ID, and apart from it the record's place in the history's
  order
- when it started and ended, by the host's clock in UTC
- the command that asked for it, and whether it was forced
- the [approval](approvals.md) that the request carried, if it had one, without
  the time that an approval can hold
- the identity of the vault root and the Norn build
- the detail level in force
- its outcome, and the cause when the change did not complete
- the folders it made, and the emptied folders it removed
- what Norn saw later, when it had to [settle the record](#after-a-crash)
- the number of findings a repair skipped, by reason
- one entry for each target: its path, the file's own path when it is a schema
  outside the vault, its earlier path when it moved, what kind of change it
  was, the names of the changed fields, the SHA-256 of the whole file before
  and after, and the target's result. For a schema outside the vault, its path
  is `.norn/schema.yaml`, where no file need stand

The record does not say who asked. Norn does not know.

### Outcomes

| Outcome | Meaning |
|---|---|
| `complete` | Every target was written or already stood as the plan wanted, and at least one was written. |
| `unchanged` | Every target already stood as the plan wanted, so Norn wrote none. |
| `refused` | A check refused the plan, so Norn wrote no target. |
| `failed` | Norn stopped before it wrote any target, for a cause other than a check. |
| `interrupted` | Norn stopped part-way and knows which targets it wrote. |
| `unknown` | Norn cannot say what it wrote. The host stopped before it saved the outcome. |
| `pending` | The change has started and has no saved outcome yet. |

A target's result is `wrote`, `already`, `not_written` or `unknown`. A finding
that a repair skipped is no target.

An outcome speaks of the targets alone. Norn can change folders even when it
writes no target. Under `unchanged`, it can have removed a folder that a deleted
or moved file left empty. Under `refused` or `failed`, it can have left a folder
that it made for a new file. The record lists these folders.

### Marks

A history also holds **marks**, which are events that are not changes: a gap, a
change of root, a change of audit settings, and a recovery. A mark appears in
queries and exports in its place in the order.

## The order of a write

1. Norn checks the plan and stages every file, as it does without a history.
2. It saves the change record as `pending`, with every target and its planned
   hashes, and waits until the disk confirms it.
3. It publishes the files.
4. It saves the outcome and waits for the disk again.
5. It answers the caller.

**No saved record, no write.** If step 2 fails, Norn discards the staged files
and refuses with `host/audit-unavailable`. No flag bypasses this, `--force`
included. Reads, previews and other vaults are not affected. Each write tries
again: once a passing cause is gone, the next write is recorded with no
recovery. Damage is not a passing cause. Once Norn has seen it, writes are
refused until a recovery finds the history whole or a new history starts.

**A refusal is recorded when it can be.** A plan refused by its checks is saved
as `refused`, and one that fails while its files are staged as `failed`. If
that save fails, the answer to the caller stands and says that it was not
recorded.

**A lost outcome never hides a write.** If step 4 fails, the files have
changed. The answer reports what was written and says that the outcome was not
recorded. While the host runs, it still knows the outcome and saves it before
the vault's next write. If it cannot, that write is refused.

### After a crash

A record left `pending` by a host that stopped is settled before the vault's
next write, by a recovery, and before the vault is unregistered. Norn first
checks that the vault's root has the identity the record saved. If it has not,
it reads nothing there, and every target counts as one that cannot be read.
Otherwise it reads each target and saves what it saw: the file matches the
planned state, matches the earlier state, holds something else, is absent, or
cannot be read. It reads a schema outside the vault at the file's own path in
the record, and does not check whether that folder was replaced. The outcome
becomes `unknown` and stays `unknown`. A file that matches the planned state
does not prove that Norn wrote it, since another writer could have made the
same edit. The observation is stored with its own time, apart from the results.

Settling reads files and writes only to the history. If it cannot be saved, the
next write is refused.

## What is private

The detail level decides what is stored, not only what is shown.

- `metadata`, the default, stores what [the list above](#what-is-recorded)
  names. It stores no field value and no note text, and neither do its error
  messages. Paths, field names and hashes can still say something about a
  note: a hash confirms a guess of the whole file. A stored
  approval is a random number and two digests, of the request and of the plan. So
  it confirms a guess of the whole request or of the whole change. It leaves out
  the time that the caller's approval can hold, because a template may have
  written that time into a note.
- `full` also stores the whole text of each target before and after the change.

The level belongs to one vault registration on one machine. It sits in the
registry file, beside the registration. No file in a vault can raise it. A
second machine, or a second registration of the same folder, starts at
`metadata`. Changing the level affects later records only.

The history's directory can be opened by its owner alone, and so can its files.
Norn refuses a history that others can open, as `not_permitted`, and does not
repair it. The remedy names the modes it needs.

## Where it lives

Each history has a random **history ID** and its own directory, `audit/<history
ID>/` in Norn's data directory, which holds one SQLite database. The directory
is apart from `vaults/<name>/`, where rebuildable state lives, so a rebuild, an
unregistration and a discarded index never reach it.

The registry entry names the vault's history ID. **A history is live while a
registration names it, and archived otherwise.** The one exception is an
archive being [purged](#reading-the-history).

- The first change to a vault whose registration names no history creates one:
  the database first, made durable, and then the ID in the registry. If Norn
  stops between the two, an unused history stays behind and the next write
  creates another. An unused history is an archive with no change records. Norn
  never removes it by itself, and a purge does.
- A registration that names a history Norn cannot find has **lost** it. Norn
  refuses the write. It never creates a replacement by itself.
- The database also holds its own ID. A database with another ID than its
  registration names is refused as damaged. So are
  [files of two histories](#files-of-two-histories) put together.

An audit setting and the history ID are not part of the registration that
clients address a vault by. Changing one does not make a saved plan stale.

### Files of two histories

The entries saved last can stand in a history's log, the `-wal` file beside its
database file. A mistake while a backup is put back can leave the log of one
history beside the database file of another. **Norn refuses such a pair as
damaged**, whichever of the two files belongs to the history that was asked for.
A recovery, a write, a query, an export and the deletion of old records all refuse
it, and so do `norn doctor` and the installation check, but for the case below.
None of them changes the database file or its log. SQLite can make or rebuild the
`-shm` file beside them, which holds nothing of its own. The list of archives names
such a pair as one that cannot be read.

The refusal says which of the files belongs to another history, and gives that
history's ID, where the files still show it. Files that cannot be read together
can lack that sign. They are refused as damaged all the same.

`norn serve --check` and `norn doctor` cannot read the log of a vault's history
that stands without its `-shm` file. They still refuse a database file of another
history and say why. Where only the log is another history's, `norn serve --check`
reports a history that cannot be read, which blocks the switch, and `norn doctor`
reports nothing. The next change, query, export or recovery gives the reason, and
both repeat it from then on. The log of an archive is read without that file, so
the installation check and the list of archives give the reason at once.

The way out is the one for any [damage](#recovery): put the right files back and
run the recovery again, or start a new history. An archive needs only its right
files back.

A history whose files belong together is not refused for this. That holds after
a crash, with a log left behind, and for a complete backup, with or without the
`-shm` file.

Norn cannot tell five mistakes of this kind:

- **A log last written by an earlier build.** Builds from before this rule could
  leave a log that does not show whose it is. Such a log beside another
  history's database file may go unnoticed, and its entries then pass for that
  history's own. A log shows it once a build with this rule has saved an entry
  to it.
- **A log from another backup of the same history.** Both carry the same ID.
- **A log that holds nothing SQLite can read.** It is empty, or damaged or cut
  short at its start. Whose it was cannot be told, so Norn uses the database file
  alone. The next entry it saves writes over the log, and a host that opened the
  history can remove the log when it stops. The database file is not harmed, but
  entries that only the history's own log held are missing. A recovery can often
  tell that much, and then says so. To get them back, stop the host and put the
  history's own log back before anything is saved.
- **A database file whose own ID is torn.** A power cut while entries are moved
  from the log into the file can leave it so. A history's own log still holds that
  part, so Norn must not refuse the file for it. Beside another history's log, such
  a file may go unnoticed, and its entries then pass for that history's own.
- **A file put in place while a host runs.** Norn compares the files when it opens or
  checks a history. A log that replaces an open one can be removed without a
  refusal, and one written over it can damage the history. A database file swapped
  at the moment Norn opens or checks the history may go unnoticed, then and later,
  and its entries then pass for that history's own. Stop the host before you put
  files back.

### Durability

Every commit is synchronized to the disk before Norn relies on it, with a full
flush on macOS. A new database and its directories are synchronized before the
registry names them. The registry change is synchronized too, and no write uses
the new history until that is confirmed. This guards against a stopped process,
and against a power cut on a local file system that supports the full flush. It
does not guard against a disk that reports a write it did not make, or against
someone who changes the file.

### Format

The database records a format version. Norn refuses a newer version without
changing it. It migrates an older one in a single transaction when it opens the
history to write, to recover or to read its records. This holds for a live
history and for an archive. `norn doctor`, the list of archives and the check
below judge an older version without migrating it. A migration changes no
record, and Norn never rebuilds an audit database from zero.

**Reading an older history needs a disk that takes the migration.** While the
disk is full or read-only, a query or export of it is refused and changes
nothing. It works once the disk can be written. The list of archives still
works.

| Format | What it added |
|---|---|
| 1 | The first format |
| 2 | The approval of a record, and an index on it |

**A downgrade across a format stops at the history.** A build that knows only
format 1 still opens the vault and answers reads, and refuses its writes until a
newer build runs again. There is no step back to format 1. It would have to drop
the approvals, and a repeated write could then no longer be answered from its
record.

`norn serve --check` judges every live and archived history with the
candidate's own reader and writes nothing. A supported or older format is
ready, and the check names an older one, live or archived. A live history that
is newer, damaged, lost or cannot be read blocks the switch. An archived one
that cannot be read is reported and blocks nothing.

The first use after a version change never withholds a vault for its history.
The vault opens and answers reads, and its writes are refused until the history
is usable.

A Norn build from before this history existed writes without recording. Norn
cannot detect such a write.

## Unregister, reuse and move

Unregistering archives the history, with or without `--keep-state`. Norn first
saves any outcome the host still knows, settles any `pending` record and saves
the age limit in force into the history. Then it removes the registration. If
the history cannot take these for a cause that can pass, such as a full disk,
unregistering is refused and names the recovery. A damaged, lost or newer
history does not hold the registration: it becomes an archive as it stands, and
the answer says what was not saved.

Registering a name again starts with no history. The new vault cannot read the
archived one through its own name. An archive is addressed by its history ID
alone.

Changing a registration's root keeps its history and adds a mark with the old
and new root. The registration goes on, so its history does too.

A change of root, detail level or age limit saves its mark first and then
changes the registry. When the history cannot take the mark, the rule for
unregistering applies. If Norn stops between the two, or the registry change is
refused after the mark was saved, the mark describes a change that did not take
effect. A vault with no history yet gets neither a mark nor a history.

## Age limit

With no limit, records are kept forever. A limit is a whole number of days, set
for each registration on each machine, from 1 to 36,500.

- A record is past the limit when it started more than that many days before
  now. A record that started exactly that long ago is kept.
- Queries, exports and the lookup of an approval leave out a record past the
  limit at once. A background pass deletes it later, in small batches. A write
  waits for one batch at most.
- A `pending` record and a mark are never past the limit. Only the
  [lookup of an approval](approvals.md#after-a-lost-reply) compares a mark's age
  with it.
- Raising or removing the limit brings back records that are not deleted yet.
- An archive follows the limit saved in it, which cannot be changed. An archive
  with none is kept forever. Only a purge ends an archive sooner.
- Norn overwrites deleted content. A copy can remain in the database file and
  its log until older readers finish and a later checkpoint completes, and in
  backups or storage that keeps old blocks. Rarely, SQLite also leaves a copy of
  part of a deleted entry, such as a path, in unused space of the file. It stays
  until that space is used again.

The limit follows the host's clock. A clock set far ahead deletes records
early.

## Recovery

`norn doctor` reports, for each vault, the last failure the host met with its
history, what a read-only look finds, and the remedy. It writes nothing, so it
cannot promise that the next record will be saved. Only a recovery shows that.

`norn doctor --recover-audit --vault NAME` tries to make the history usable:

1. It opens the database and checks its integrity.
2. It saves any outcome the host still knows, and settles as `unknown` only a
   `pending` record whose outcome no host knows.
3. It saves a recovery mark, which proves that a record can be saved.

A recovery never runs beside a write to the same vault.

That is enough for a passing cause: a busy database, a full disk with space
again, or a corrected permission.

A recovery that fails lifts no refusal. Damage or a loss that Norn has seen
still refuses the vault's writes, and so does any that this recovery found.
What the recovery saved before it failed stays: outcomes, settled records and
its mark. It changes no other entry. The answer gives the cause:

| Cause | Remedy |
|---|---|
| `busy`, `no_space`, `not_permitted`, `io` | Correct the cause and run the recovery again. |
| `damaged`, `lost` | Put a backup of the history's directory back and run the recovery again, or start a new history. |
| `newer_format` | Use the Norn build that wrote it. Starting a new history is not offered. |

Norn cannot tell how old a backup is. Records made after it can be missing,
which is why a recovery leaves a mark. Only some of those marks make the lookup
of an approval answer that the first call
[could not be checked](approvals.md#after-a-lost-reply).

### Starting a new history

`--start-new` adds that choice, for `damaged` and `lost` only. Without approval
it changes nothing. It shows the vault, the cause, the history that will stop,
where its files stay, and an approval token. `--approve TOKEN` carries it out.
The token covers that vault, that history, its cause and the state of its
files, so an approval is refused once any of them changes. `--force` and
`--yes` do not approve it.

1. Norn creates a new history whose first entry is a gap mark: the earlier
   history's ID, the cause, and where its files are. It makes that durable.
2. It changes the registry entry to name the new history.

The earlier files are never moved, copied or changed, and the registry change
is the only step that takes effect. If Norn stops before it, the vault still
names its earlier history and still refuses writes, and the recovery can be run
again. The gap mark left in the unused history then describes a switch that did
not take effect. Once no registration names the earlier history, it is an
archive.

No recovery writes to the vault's files.

## Reading the history

`norn audit` lists a vault's records and marks, newest first. It reads the
history alone, so it answers while the vault is still being indexed. A list
never carries stored text, and says when a record holds it. `--record ID`
returns the text of that one record, as naming a record does over MCP.

Lists, exports and cursors follow the history's own order, never the clock.

- `--since` and `--until` take a time or a day, compared with a record's start
  and a mark's own time.
- `--path` matches a target's path, its earlier path, the file's own path when
  it is a schema outside the vault, or a folder above any of them.
- `--record ID` names one record.
- `--outcome` takes any of the outcomes, and can be repeated.
- `--history ID` reads an archive in place of a registered vault.
- Different filters must all match. A page has a limit and a cursor that
  belongs to its query. Records added later do not move the page.

A gap mark and a recovery mark are shown wherever the selected time range
includes them, whatever the other filters are.

`norn audit export` writes the same selection as JSON Lines, oldest first. The
first line describes the history and the selection, then each line is one
record or mark, with the text a record holds, and the last line gives their
number. **An export without its last line is incomplete.** The selection is
fixed when the export starts. If a selected record is gone before the export
reaches it, because the age limit deleted it or a backup without it was put
back, the export fails and says so. An export to a file appears under its name
only when it is complete. An export changes no record, and no write waits for
one.

`norn audit archives` lists the archived histories: the ID, the last known
vault name and root, the time range, the number of records, the age limit, and
any that cannot be read.

`norn audit purge ID` deletes one archive for good. Without approval it shows
what would be deleted and a token, and `--approve TOKEN` carries it out. The
token covers that archive alone. `--force` and `--yes` do not approve it. A
live history is refused.

A purge first marks the archive as purged, which hides it from lists, queries
and the installation check. Running the purge again, or starting the host,
finishes one that was interrupted.

A purge waits while the archive is being read: for a page, for a part of an
export, or for the archive list. It does not wait for the rest of a query or an
export. If new reads keep starting, it keeps waiting. Once the archive is
marked, every later read of it fails. An export that goes on says that the
history was purged. The next page of a query is refused as `unknown`, like any
ID that names no archive. A purge does not wait for a page or a part that began
before the vault was unregistered, and that read can fail.

### Answering a repeated write

A caller that lost the reply to an approved write can send it again. If the plan
no longer matches its approval, Norn looks for that approval in the vault's live
history and [answers from the record](approvals.md#after-a-lost-reply). The
history can only explain why nothing is written. It never permits a write, and
no plan depends on it.

## Interfaces

| Request | CLI | MCP |
|---|---|---|
| Query records and marks | `norn audit` | `audit` |
| List archives | `norn audit archives` | `audit_archives` |
| Export | `norn audit export` | Not offered. `audit` pages through the same selection. |
| Recover, start a new history | `norn doctor --recover-audit` | Not offered |
| Purge an archive | `norn audit purge` | Not offered |
| Settings | `norn vault set --vault NAME`, with `--audit-detail LEVEL` or `--audit-max-age DAYS\|off` | Not offered |

Recovery, purge and the settings are left out of MCP because each can end
access to evidence about what an agent did, or start storing private text. An
answer to a write names its record ID, and says so when its outcome was not
recorded.

## Cost

A write adds two commits that wait for the disk, or one when it is refused. The
work follows the number of targets, never the length of the history. A query by
time, record, path or outcome uses an index, and so does the lookup of an
approval. A test counts the commits and the rows a write touches, on histories
of different lengths.
