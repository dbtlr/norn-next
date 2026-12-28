# Reviews and approvals

A preview can answer with a short **review** and an **approval**. The review
lists what a write would do. The approval is a short value that stands for the
exact plan behind that review. To apply it, the caller sends the same request
again with the approval. Norn plans the request afresh and writes only if the
plan is the one that was reviewed.

This page is the contract for that exchange. [Audit history](audit.md) is the
contract for the record that a repeated write is answered from.

## What an approval promises

1. **It covers every change and every warning.** A review shows them all, and an
   approved write whose plan or warnings differ in any way writes nothing. What a
   review tells beside them about a repair is not covered: the confidence, the
   counts, the cursor and the advisories can differ when the write lands.
2. **The host keeps no plan.** Everything the second request needs is in that
   request. An approval works after a host restart.
3. **The audit history can explain a refusal. It never permits a write.** Only
   a plan that matches its approval permits one.
4. **It is not a permission or a secret.** It ties a write to one plan. It does
   not prove that anyone read the review. A client that must ask a person before
   a write gates the write itself.

A write without an approval works as before: Norn plans it and writes
immediately.

## Which requests

All ten commands that write files through a plan take part: `apply`, `set`,
`edit`, `new`, `move`, `delete`, `rewrite_wikilink`, `repair`, `init` and
`vault_migrate`. They share one planner and one applier, and one way to approve.

Two fields join each request.

| Field | Values | Meaning |
|---|---|---|
| `answer` | `full`, `short` | How much the answer holds, a refusal included. Without it, `full` on the wire and `short` over MCP. |
| `approve` | an approval | Write only the plan this approval stands for. Refused on a preview. |

`init` and `vault_migrate` no longer take a whole plan as `expected`. An
approval replaces it.

`apply` still accepts a full resolved plan. Such a plan can also be previewed
and approved.

## The review

A preview that asks for a `short` answer gets the outcome `reviewed`. It holds:

- **`approval`**, unless [the same request could not be applied](#when-a-review-has-no-approval).
- **`changes`**, each with its kind and every path it touches. A move gives both
  paths. A rewritten link gives the old and the new address, and every note that
  holds it. A written schema or vault config gives the file it lands in, which for
  a schema can be outside the vault.
- **`folders_made`** and **`folders_removed`**.
- **`warnings`**: every one the [forecast](glossary.md#product-language) holds.
  These are the schema violations that force lets through with the rules they
  break, the links to look at, the notes whose links could not be checked in
  full, the files a folder move leaves behind, and the targets that drifted or
  already landed.
- **`repair`**, for a repair alone: the skipped findings counted by reason, how
  many selected findings remain, the cursor of the next batch, and the number of
  repair advisories.

An empty list is left out.

**Equal changes are stated once.** One change to many notes is one entry that
lists every path. For each note, the entries are in the order in which it is
changed. So a change is stated again if a note that it touches was changed in
between: a field set to `one`, `two` and `one` gives three entries. The links,
headings and tags that a plan rewrites are written after every other change, so
their entries follow no order.

Equal warnings are stated once too. A path is never left out or replaced by a
count. Skipped findings and repair advisories are the only things counted,
because a skipped finding is not a change and an advisory is about the vault's
schema.

**Note text the caller sent is not repeated.** A change names its heading, and
leaves out the note text and the replaced text that came with the request. A field
that a change sets is shown with its value, so that a reader sees what they
approve. That includes the `fields` argument of `new`. Frontmatter inside a new
note's own text is note text.

**What Norn worked out is shown in full.** This includes:

- the path of a note created by a rule, with any number in its name
- a field that a default or a template filled, with its value
- body text that a template wrote
- the notes that a filter or a folder selected
- each value a repair writes, and the confidence of the fix

A repair also shows the value it replaces when the finding holds one. A finding
keeps at most the first 256 bytes of a value, and the review says when it is cut.

A `full` preview answers `previewed`, with the resolved plan and its forecast as
before. It carries the same approval.

### When a review has no approval

A refusal can hold a review of the part that still resolves. That review has no
approval if sending the same request again could not apply it: an operation did
not resolve, a check refused the result, or the request carried a resolved plan
that no longer fits. The caller changes the request and previews again.

A review also has no approval when the applier refused after the plan was made,
for example because a file changed in that moment. Its plan was refreshed from
the refused one, and not made by planning the request, so no second planning
could match it. The caller previews again.

## The approval

An approval is an opaque string of at most 80 characters, safe in JSON, a shell
and a URL. It holds:

- a version
- a random number, so that no two previews give the same approval
- a short digest that tells [the request it was given to](#the-same-request)
- a SHA-256 digest of the resolved plan without its `provenance`, the whole
  forecast, the file that a schema write lands in, and the clock reading below
- the time that the preview read from the host's clock, if its plan needed one

**One approval stands for one preview.** Without the random number, a change that
was made, reverted and previewed again would get its first approval back. A
second call could then be told that its change was already applied, on the word
of the older record.

A plan names a schema by its place in the vault, and the registration decides
where that file is. So the digest covers the file itself. If the registration
names another schema file after the preview, the approval no longer matches, even
if both files hold the same bytes.

`provenance` says what a repair was planned from. It holds a number that any edit
in the vault changes, and no check reads it.

**The second planning uses the preview's time.** Otherwise a template that
writes the time could never be approved. A filter that asks for `today` also
keeps the day of the preview. A new approval that comes with a refusal keeps that
time too, because its plan was made with it. A new preview reads the clock again.

**An approval does not expire.** It stops fitting when the plan changes. A string
that is not an approval is refused as an unreadable request. An approval whose
version this build does not write never matches a plan.

## An approved write

Norn plans the request as a preview would, then compares.

| The second planning gives | Answer |
|---|---|
| The same plan and forecast | Norn applies it. |
| Another plan or forecast | Refused, unless [an earlier attempt](#after-a-lost-reply) explains it. |
| A refusal that comes from what the vault holds, or nothing to do | The same as another plan, but for [something in the way](#limits) of a resolved plan. |
| A refusal of the request's own shape, such as a plan that uses one operation ID twice | The same as another plan. |
| A refusal because Norn could not plan against the vault | That refusal, as it is. Norn looks for no earlier attempt. |

The last row is about the meaning of a refusal and not its code. It covers every
`host/` code, and also `vault/transition-withheld`, `vault/root-changed` and
`vault/write-failed`. A [match set](glossary.md#product-language) that Norn could
not confirm in time is the exception. It is answered as another plan is, so that
an earlier attempt is still found.

The comparison is strict: it fails if the plan or the forecast differs in any
way. For example:

- a note that the change touches differs anywhere
- a link that the change depends on resolves differently, or a new link names a
  note that the change moves or deletes
- a note joins or leaves the selection
- a folder move would leave another file behind
- a folder to be made now exists, or a folder to be removed is no longer empty

An edit is unrelated, and does not matter, when it leaves both the plan and the
forecast equal.

**A note saved at that moment can be missed.** The second planning works from the
changes that Norn had received when it started. A note saved after that, or just
before it and not yet received, can join a selection or link to a note that is
moved or deleted, and the write still goes ahead. A write without an approval has
the same limit.

**A plan that requires an exact [match set](glossary.md#product-language) waits
first.** With an approval or without one, Norn plans such a write only after it has
received every change made before the write arrived. So a note saved and closed
before the write was sent is always counted, in the match set and in everything
else that is planned. Norn looks for new changes once more, just before the first
write. A note saved after that look can still be missed, as can one saved just
before it and not yet received. And Norn counts only what the operating system
reports. A native watcher does not hear of a note that another machine saves to a
shared folder, and a polled one sees it once it appears on this machine.

The wait ends after five seconds at most. If Norn has not received the changes by
then, or the vault's root takes no new file for the hidden one that it [waits
with](architecture.md#read-a-snapshot-check-a-write-against-the-files), it does not
know which notes match, and the second planning ends in a refusal that says why.
Nothing is written, and the same call can be sent again. That does not help while
the root takes no new file, and a polled vault too large to scan in time can refuse
such a write every time. An approved write is then answered as [any other
mismatch](#after-a-lost-reply) is. So a repeat of a call that already made its
change is still told so, although this time the wait failed. A root that is missing
or was replaced, and a watcher that was lost, end the wait with their own refusal,
and Norn looks for no earlier attempt.

A preview does not wait for this, so its match set can be a moment behind the
files. The approved write checks the set again.

**The plan that is compared is the plan that is applied.** Norn does not plan a
third time. The applier still makes all its own checks, so an edit that arrives
after the comparison is refused as it is for any plan.

**A mismatch is `vault/approval-refused`.** It writes nothing. Its detail holds
what the fresh planning gave and what is known of an earlier attempt. The fresh
planning gave one of these:

- a new review with a new approval. With `full`, it is the full plan and forecast
  with a new approval
- the refusal that the planning ended in
- the statement that nothing is left to change

A request that carried a resolved plan always gets the full plan.

### Short answers to writes

With `short`, a write that lands answers `written`: whether the index holds the
change yet, the files written, the files that already stood as planned, the
folders made and removed, the warnings, the audit record, and for a repair the
same `repair` part as its review.

- A write that is interrupted, fails or has an unknown outcome still answers with
  the full plan, because finishing it needs the plan.
- A refused plan answers with a review in place of the plan and forecast,
  [without an approval](#when-a-review-has-no-approval). A request that carried a
  resolved plan is answered with the full fresh plan.

## After a lost reply

A caller whose reply to an approved write was lost sends the same call again.

| What happened to the first call | Answer to the second |
|---|---|
| It never arrived | The change is applied. |
| It finished | `already_applied`, with the record and its files. Nothing is written. |
| It finished, and the approval was given to another request than the second call | `vault/approval-refused`, with the record of the first, its files, and what the fresh planning gave. Nothing is written. |
| It stopped part-way | `vault/approval-refused`, with the record, what became of each file, and what the fresh planning gave. Nothing is written. |
| Norn cannot tell | `vault/approval-refused`, with the record if there is one, what Norn saw of each file later, and what the fresh planning gave. Nothing is written. |
| It wrote nothing, and the vault changed or Norn could not confirm the match set | `vault/approval-refused`, with what the fresh planning gave. |

`already_applied` is an answer and not a refusal, since the approved change was
made. A repeat that carries a resolved plan can get another answer if
[something is in the way](#limits).

**`already_applied` answers only [the request the approval was given
to](#the-same-request).** A caller can put an approval that is already used on
another change by mistake. The answer is then a refusal that names the finished
record and its files, and gives what the fresh planning gave. It does not say
whether the change asked for was made: look at the files before you approve a new
review.

**`init` and `vault_migrate` load what they wrote.** The first call may have
written its files and then been refused the reload, and no record holds that. So
a second call that finds the change already applied reloads the vault again and
reports a refused reload as the first call would have. It writes no file of the
vault. If the first reload worked and neither control file has changed since, the
second one changes nothing. A later edit to one is loaded, as by any reload.

**The plan is always compared first.** Norn looks for the approval in the
vault's history only when the plan does not match. If the first call wrote
nothing, and nothing that the plan and forecast depend on has changed, the plan
matches and is applied, whatever the history holds. A first call that was refused
or failed can leave a folder that it made. The second then gets a new review.

**A second call waits for the first.** Planning, comparison and lookup happen
after every change of that vault that was accepted earlier has ended. So a second
call never reports a first one that is still running.

**The history is brought up to date before the lookup.** Norn saves any outcome
that it still knows and could not save before, and
[settles](audit.md#after-a-crash) any record that a stopped host left pending. If
it cannot save either, for example on a full disk, or if a record that holds the
approval is still pending, the first outcome could not be checked. The answer is
`vault/approval-refused`, which says so and names the record if there is one. A
pending record never counts as an attempt that did not run, because its files may
have been written.

**Which record answers.** Several records can hold one approval. Norn takes only
those made under the vault root that stands now.

1. The newest record that is `complete`, `unchanged`, `interrupted` or `unknown`
   answers. `complete` and `unchanged` answer as finished, and `already_applied`
   needs the request that the approval was given to. That holds even if another
   request made the newest record.
2. A record that is `refused` or `failed` wrote no file, so it counts as an
   attempt that never ran.

**A history that cannot be read** gives the refusal with what the fresh planning
gave, and says that the first outcome could not be checked. An approval that
another version of Norn gave is answered the same way, because this one cannot
look for it.

**A history can say that it may lack records.** A
[recovery](audit.md#recovery) leaves a mark in it that says so if it:

- started a new history in place of another
- followed damage, loss or a missing log
- named outcomes that the history had no record of

If no record answers in such a history, the first outcome could not be checked
either, because the history cannot say which records are gone. This lasts until
the mark is older than the days of the age limit now in force, and for good
without a limit. A limit that is raised or removed can make an older mark count
again.

A power cut can leave a history whose log is gone, cut short or damaged. Norn
notes that when it opens the history, and the vault's status says so. If no record
answers, the first outcome could then not be checked either. A recovery replaces
the note with a mark that says the same.

### The same request

An approval is given to the request that was previewed. A later call is the same
request if it asks for the same:

- `apply`, `set`, `edit`, `new`, `move`, `delete` and `rewrite_wikilink`: the
  operations that the call stands for, with `force` and the footnote. So a `set`
  and an `apply` of the same operations are one request. For a resolved plan it
  is the whole plan without its `provenance`.
- `repair`: the command and its arguments. A `threshold` that is left out is the
  same as its default written out.
- `init` and `vault_migrate`: the command.

The vault, `mode`, `answer` and `approve` do not count, and neither does the
interface. Two filters that select the same notes are two requests, and so are a
resolved plan and the operations it came from.

A plan that matches its approval is applied, whichever request asks for it. The
record does not say which request that was. So a caller that applies with another
spelling than it previewed gets a refusal if it repeats that call, although the
call made the change. Send the write as it was previewed.

### Limits

- A write without an approval has no protection against a repeat.
- If a write stops part-way and its reply is lost too, the caller no longer has
  the full plan. It reviews what is left as a new change. A move that stopped
  half-way can need repair by hand.
- If the notes return exactly to their earlier state, the same approval applies
  again.
- If the host's locale changed in between, and a template writes a date in words
  under a schema that names no `locale`, the plan differs and the approval is
  refused.
- If the record is past the age limit, or the vault was registered again with a new
  history, the second call gets the refusal with a new review.
- If a backup of the history was put back, later records can be gone without a
  sign, whether or not Norn was running. Unless the history shows one of the signs
  [above](#after-a-lost-reply), the second call can get the refusal without a word
  about the first. A recovery after a cause that passes, such as a full disk, or
  with no earlier refusal leaves none, unless it finds the log missing or names
  outcomes that the history had no record of.
- If a request carries a resolved plan, the plan and the forecast can still be
  equal although something is in the way. That is something other than a file
  where the plan creates a note or moves one to, such as a folder or a symbolic
  link, or something other than a folder where it makes one. The write is then
  refused as `vault/plan-refused` and recorded, as one without an approval is,
  and the answer says nothing of an earlier call.
- Two callers that approve the same review make one change. The second is told
  that it is already applied.
- An answer of `already_applied` speaks of the first call. Someone may have
  edited the files since.
- For a repair, `already_applied` does not say what the repair has left. Preview
  it again.

## Interfaces

The wire and MCP offer reviews and approvals. The CLI keeps its prompt and its
saved plan files. It uses an approval itself for `norn init` and `norn vault
migrate`, where it once sent the whole plan back.

## Cost

The preview plans the change, and the approved call plans it once more, as every
write does. Only a write that requires a match set also waits for the changes made
before it: about as long as the watcher takes to report one change, or up to a few
scans of a vault watched by polling. The comparison follows the size of the plan. A
lookup happens only after a mismatch, uses an index, and does not grow with the
number of records. One that finds none also reads the marks that recoveries left.
