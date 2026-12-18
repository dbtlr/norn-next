# Architecture

`norn` is a Markdown-vault engine: it derives queryable state from a directory of Markdown
files, keeps that state current as the files change, and applies planned mutations back to
them.

This document is the invariant spine and the crate map, and it is the **authoritative form
of both** — the contract reviews enforce against.

The design passes that derived this content are recorded as Mimir artifacts: **NORN-a1**
(the decisions taken before this repository existed), **NORN-a4** (the crate-boundary
pass), and **NORN-a6** (the Layer 1 substrate pass). Those are evidence about how the shape
was reached, consultable and citable; they are not authority. Where they and this document
differ, this document governs. Decisions taken from here are recorded as ADRs only when they
pass the admission bar in [`AGENTS.md`](../AGENTS.md); implementation cadence creates no
documentation obligation. The qualifying durable rationale is indexed in
[`decisions/README.md`](decisions/README.md).

---

## Part I — The invariant spine

These invariants bind the whole system. Each section below names its own gates where it has
them, and marks the judgments that are review acts instead. When a gate arrives is not this
document's concern; the comments in `.github/workflows/` are the in-repo operational marker.

Ordinary functional coverage and cheap structure checks gate per PR, alongside focused
macOS native contracts and the folding-root spelling bar. Dedicated counter, memory,
fault and compiled-audit lanes run in full nightly/manual regression. **Clocks and trends
live in the scheduled and dispatched measurement lanes, the hour-long serving soak among
them, and never fail a pull request.** [CI coverage](ci.md) defines candidate identity,
release verification and failure response. [ADR
0055](decisions/0055-stable-releases-require-regression-and-soak-evidence-for-the-exact-source.md)
records why evidence kind, rather than observed runtime, owns that division, and which
evidence a stable release needs. A review-held judgment has no lane
at all, which is why each section says so where it applies — a review-held invariant rots
quietly.

### 1. The memory invariant

**Peak memory is a function of the working set, not of vault size.** A request that touches
ten documents costs the same whether the vault holds one thousand or one hundred thousand.
Nothing streams a whole vault through RAM — not a walk, not a query, not a mutation plan.

The invariant is *measured*, not asserted:

- Full nightly/manual regression asserts peak memory at a realistic ~2k-document profile, alongside
  size-independence pairs expressed as counts rather than clocks. Every measured process of
  the memory lane first makes every mapping of its executable file wholly resident. The
  attach, read and plan ceilings run on a real `norn serve` and bound its peak minus the
  peak of a null server: the same binary listening without a registration. Both then hold
  the same executable pages, which grow with the codebase rather than the vault, and the
  same runtime, so the difference leaves them out. Each reports its executable mappings'
  residency, and one whose mappings are not wholly resident fails. In-process, a separate
  bar holds a null child's peak above its code, the fixed cost of a host and an empty
  attach. The attach and read pairs carry a byte bar on the larger profile's peak above
  the smaller's.
- The serving soak (`serve-soak.yml`) records two peak-memory readings each run
  on a real `norn serve` working the ≥5k profile's tree, both above the least of
  three null servers, and they are separate gates with separate ceilings. The
  first is the host's own: the highest anonymous memory, resident or swapped,
  the process reaches while working that tree, sampled from the moment the
  attachment is ready, so it is the peak the hour sustains and not the attach's.
  **The second covers the attach and the heal**, which are ahead of that first
  sample and which the full-regression attach ceiling bars only at 2k: the
  kernel's high-water mark for the whole run, read once when the load ends, so
  it answers for the run from its first instruction rather than for the ticks a
  sampler happened to take — the first attach, its heal, and the deliberate
  recovery's re-attach alike. Each ceiling is authored off a full hosted hour
  per [ADR 0007](decisions/0007-authored-measurement-thresholds.md), and the
  run's evidence records each reading beside the ceiling it was judged by, so
  release verification refuses a run whose readings breach them. A
  baseline moves only by a reviewed edit, and the downward direction of that movement is
  review-held rather than mechanized — nothing here fails a raised baseline, so
  this is a place this section's own rule applies: a review-held invariant rots
  quietly.
- The mechanized form is a flat-slope requirement, and it runs in the same
  lane: the host attaches the ≥5k profile's vault and works it for an hour
  under file churn and MCP reads while the run samples its anonymous memory,
  and the run compares the second quarter's mean against the last, leaving the
  warm-up quarter out. That comparison is one the run makes against itself, so
  no recorded history decides it. A run shorter than half an hour reports its
  slope without judging it, and such a run never qualifies as release evidence.

Superlinear payloads are defects, and bounded ones stay bounded on the wire and at rest
alike — see the [bounded candidate head of 5](#the-crates) in the `norn-wire` membership
rule.

### 2. The heal ladder

Derived state is always rebuildable, and the system reaches for the cheapest rung that
restores trust. Three rungs, cheapest first:

1. **Scoped increment** — the watcher reports filesystem facts; the increment touches only
   the changed set. This is the warm steady state.
2. **Full tree heal** — attach and recovery establish watcher coverage, heal, drain the
   filesystem facts accumulated during the heal, then publish `Ready`. The coverage boundary
   and drain are defined by [ADR 0017](decisions/0017-watcher-synchronization-gates-readiness.md).
   The heal adds missing, updates changed and prunes deleted. "Update changed" is decided by a
   content hash, never by a stat comparison — see [the trust model](#5-the-trust-model).
   Deliberately unoptimized, and billed once to the first request under a framed `Warming`
   progress display. Its resumable-friendly shape is carved for a later stat-prioritized,
   progressive-verification evolution; nothing measures it today.

   **The prologue comes before the heal, and the display says which of the two an entry is
   in.** Before a document is read, an entry takes sole maintainership of its own derived state,
   resolves and sweeps its shadow home, establishes change detection over the tree, and
   opens the derived state a read answers from. The first request is billed for all of it,
   and none of it counts a document — which is why `Warming` carries a typed phase beside
   its counters rather than counters alone. An entry that has not finished that prologue
   and an entry whose heal is not advancing are different waits, and zero healed against an
   unknown total is the whole truth of both.

   **A waiting client extends its wait only on forward movement of one run.** `Warming`, in
   a status and in a `host/entry-not-ready` refusal alike, carries a `run`, a `step` and the
   step's counters. A heal over an existing store — an attach, a recovery, a schema reload —
   has no step and counts entries checked, usually without a total. A from-zero build
   reports five steps in order. The `names` walk includes attachments, so its count can
   overestimate the documents processed by `content` and `structure`. The `link_health`
   step counts judgment pages. The `full_text` step counts indexed rows and uses the
   structure pass's count as its initial estimate. Requeued changes leave the step's
   count unchanged. Within one run a reading never goes back: the host begins a new run wherever
   its next reading would — a count lower, an earlier step, a heal turned into a rebuild, a
   prologue entered again, the teardown. A host-wide counter starts at a random
   offset so a replacement process serving the same build and port is unlikely to reuse
   the last run identifier. Clients compare identifiers for equality only.
   `NotReady::advances_over` is the one test of progress: the same run, and the prologue
   left, a later step, or a higher count in the same step. A repeated reading, an estimate
   that moved alone, a new run, another vault's warming and a heartbeat are not progress.
   Counters wake no waiter. Each report takes the entry gate once. The names walk and
   existing-store heal report per entry checked. Content, structure and full text report
   per chunk, and link health reports per judgment page.
3. **Rebuild from zero** — the derived database is discarded and rebuilt.

Vault files are never the thing being healed; they are the source of truth. The ladder
splits across the two effect seams: tree-walking rungs orchestrate through `norn-fs`,
database-side rungs (store schema fingerprint, rebuild-from-zero) split across the substrate
seam the same way every database-side act does: `norn-db` runs the open ceremony and types what
it found — the fingerprint and the schema digest it is read from, the file removed, the database
opened again — and `norn-store` reads that outcome as which rung the state is at and owns what
its own pinned keys mean. A rung may be subdivided; a fourth escape hatch
may not be added.

**Rung 3 has five triggers, with different lifetimes.**

- **A DDL change during development.** Store schema version is **4**, with one
  normalized resolution key per key space and anchored links held by key and anchor value. A fingerprint or version mismatch in
  the meta table is resolved by rebuilding from zero.
- **A root proving a case behaviour the store was not derived under** — at any time. The
  store records the path order its rows were derived under in `meta`, beside the store
  fingerprint, as a rebuild input: document identity — which spellings are one row — follows it, and no later derivation converges it. Resolution keys are independent of
  this filesystem fact. An attach proves the order through its new coverage before it opens the store and
  opens it under that order, and the open rebuilds from zero where the recorded order differs,
  none is recorded, or the recorded value is one no build writes, reported as the store's own
  rebuild reason naming what the store records and the order the root proves. A recovery
  installs new coverage over a store opened under the old coverage's proof, so it judges the
  store against the new proof before it pins or derives anything, whatever its declaration
  reads as, and a moved order is routed to the host's rung-3 leg, which rebuilds the store
  under the proven order and derives the vault again where the declaration is one this build
  reads. A reload installs no coverage, so the store it holds was opened, judged or rebuilt
  under the standing proof; after it refuses a declaration this build cannot read, it judges
  the order again as a guard ahead of its pin.
- **A derivation that writes different rows for the same bytes** — at any time. The host names
  the derivation its build writes rows by with a version, and the store records it in `meta`
  beside the store fingerprint and the path order, as a rebuild input: an increment derives a
  file again only when its bytes move, so no later derivation converges rows an earlier one
  wrote. Every open is under the build's version — an attach's, and the reopen rung 3 makes —
  and it rebuilds from zero where the recorded version differs, none is recorded, or the
  recorded value is one no build writes, reported as the store's own rebuild reason naming what
  the store records and the version the build derives under; where the order moved too, the one
  reason names both. A running build's version does not move, so a store already open is not
  judged against it again. A digest holds the version honest: a pinned corpus is derived from
  zero, every derived column of every lane-1 table is digested, the full-text index digested as
  its vocabulary, and the digest is pinned beside the version it was taken under, so a digest
  that moves while the version does not fails. See
  [ADR 0026](decisions/0026-a-derived-store-records-the-derivation-that-wrote-it.md).
- **A from-zero build that did not finish** — at any time. The store records an
  under-construction mark in `meta` when it is created, in the transaction that records its
  fingerprint, path order and derivation version, as a rebuild input beside them, and clears
  it in the transaction that ends step 5 and installs the full-text triggers — rung 3's,
  once its integrity verification has passed over the completed full-text index. An open
  that finds the mark rebuilds from zero and reports the store's own rebuild reason before
  judging the temporarily incomplete schema; mode adoption still refuses a throwaway open
  over a durable store. An interrupted build is never resumed over what it left. A
  build that failed while the process lives is not resumed either: the recovery or reload it owes
  meets the partial store and owes rung 3, which discards it and builds from empty. Every
  from-zero build — a first build, an open-time rebuild, rung 3 and the deferred first build
  of a vault whose declaration this build could not read — runs one construction path; the
  ordinary heal maintains only a finished store. The canonical construction names every
  document first, reads and writes content second, and scans stored bodies for structure
  third. A vanished or byte-quarantined provisional name is withdrawn without a tombstone;
  a broken document keeps names alone and leaves the content and structure queues.
  During the first three steps, accepted roots run ahead through the same routines.
  Link health is judged fourth and stored bodies are full-text indexed fifth. The capabilities
  each step completes publish to early reads as it ends, as [ADR
  0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md) rules.
- **Corruption, or any state the lower rungs cannot resolve** — at any time, before or after
  release.

At the first release, the current version freezes as the first migratable baseline. From then on the
**migrations pillar is the store schema evolution path**, and rebuild-from-zero narrows to the
other four triggers; the under-construction mark outlives the first release, because a build
interrupted after it is as unfinished as one interrupted before.

**The substrate types damage; the store reads the rung; the host routes it.** An open
resolves the damage it can see for itself, and it can see only the store schema — so a page
that reads corrupt under a warm increment, a full-text index that stopped agreeing with the
column it indexes, or a value outside a closed vocabulary is damage a *later* operation meets.
Every such refusal is typed as damaged state at the operation that met it, and the driver
codes that qualify are `norn-db`'s judgment to make because SQLite is `norn-db`'s to own: the
substrate performs the operation and types what it met, and `norn-store` reads that verdict as
which rung the state is at. An open splits the same way: whether the file is a database this
build wrote at all is the substrate's verdict, and what the store's own pinned keys mean is the
store's. What the host does with the verdict is the rung: trust is
withdrawn under a reason of its own, the store is consumed and its file discarded, a database
is created in its place, and the vault is derived into it by the same heal an attach runs.
**A damaged verdict never re-enters the lower rungs** — a retry, or coverage re-installed
over the same database, meets the same page again — so the requirement damage sets dominates
the one a broken environment sets wherever both stand.
Watcher coverage and the maintainer lock stand through the rung: neither is what was damaged.

**An attach runs the rung inline, and publishes no verdict for it.** An entry holding no
coverage owes an attach before it owes a rung, so a verdict published from an attach would
be answered by a second attach against the same file and the same page. The attach that
meets damage in its own heal therefore resolves it where it stands, and a rung-3 run reached
that way is not observable in the trust stream — the same silence a rebuild-from-zero at open
time already carries. What a client sees is Warming, then Ready. Every other route publishes
the verdict, because every other route is an entry that holds the store the rung will replace.

**Silent damage is asked about on a schedule.** The verification that compares the database
against itself is the only thing that meets damage no read fails on, so it runs hourly as one
background unit on the background lane — off the request path, never per request, and off the
vault's claim. It runs every check through read-only connections to the store: the read-only
checks over one snapshot, and the full-text check, which is a write, on a copy of the store
written into its derived directory, so it never holds the store's writer. A from-zero build and a rebuild
still close with the whole verification on the writer they hold.

**Every rung is reached by a test, across two suites**, and both are built: the churn suite
reaches everything it states, and the induced-failure suite reaches every row of its table.
Each suite below says how. The former dormant pinned-candidate certification harness
(`certify.yml`, `soak.yml`, `norn-testkit::certification`, `norn-testkit::corpus`, and
`norn-testkit::regression`) has been retired in favor of the active PR (`ci.yml`) and
nightly (`regression.yml`) suites plus `serve-soak.yml`, the hour-long serving soak that
runs as a scheduled canary on changed main and by dispatch on an exact candidate.

Rung 1 is the **churn suite**'s — bursts, atomic replaces, branch flips, mid-mutation
edits — whose bar is convergence-to-equivalence with a from-scratch build. Its settle
budgets, proportional to the changed set, are runaway bounds rather than bars: a settle
that reaches one is stuck, and how long one really takes is a clock the per-PR lane does
not read. It is the warm path, so it is reached by ordinary
operation rather than by injected failure. **That suite is built**, and it is two halves:
`norn-testkit`'s churn driver holds the workload families as seeded scripts, each step
saying in words what it does to a tree, and `norn-host`'s churn suite applies them to a
live vault a production attachment is maintaining. Five families run — ordinary editing
across nested directories; atomic replacement, movement, and the case flip whose meaning
the volume decides; burst and coalescing pressure; transitions between readable,
quarantined and degraded documents under a schema replacement; and what external tools do,
which is editor saves, a sleep's catch-up batch, and edits landing during an active heal.
**Every family runs in phases with a settle between them.** A modification is only a
modification against a row a host already holds, so a workload whose creations and its
edits land inside one poll window asks a host for nothing but new files; each family
therefore puts its content in the tree, is settled over, and only then edits, moves and
removes it. One case lands that changing phase while no host is attached at all, which is
the lane where the attach heal rather than a watcher report is what has to converge it.
Each settles on a **census** — every markdown place holding the row its bytes
imply, keyed by identity so a volume that folds ASCII case is judged the way it resolves those names, and the
vault's schema declaration agreeing with the pin the store holds — and is then compared
with a second derivation built from zero over the same final tree. Two claims stand between
a phase's acts and its settle, because a phase that changed nothing satisfies every bar
after it: **a non-empty script whose census reads exactly as the one it opened against
fails there**, and every place that held a row before the phase and holds none after it is
a death the store is then required to hold a tombstone for at the phase's settle. The death
prune does not run inside that window, because its first period after attach is longer than
any phase's window, so the claim certifies that each removal recorded its death. How long the
store then keeps a death is the death prune's rule ([ADR 0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md)), which the store's own
suite holds. That second claim is the churn
suite's alone — deaths are outside the two-store comparator by construction, since a
derivation from zero records none, so the per-store leg reads the pillar's shape and the
suite that took the documents away reads its membership. The window between one
heal's enumeration and its opens is not reachable from outside a host, so the workloads are
staged through the same seams in `norn-host`'s own suite; what the churn suite does reach
is the coarser overlap, by racing an attachment until it catches a heal already half way
through its walk and then witnessing the result in the provenance the store recorded its
deaths under. Beside the convergence bars are
**cost bars**, read off the account a host's jobs write: each is a bracket, under a ceiling
stated over the changed set and over the floor stated for no changes at all. A third claim
is asserted beside every reading in that same lane — that the ceiling the reading passed
under is below half the vault's documents — so a bound wide enough to admit re-reading the
vault fails where it is read rather than in an arithmetic identity check that attaches no
host. What says those counters move at all is a seeded control: one document, settled over,
edited once, and the account required to show it. What the suite does not state is a
wall-clock ceiling on settling — its budget grows with the changed set and is a runaway
bound, and a ceiling tight enough to fail a slow convergence stays the scheduled lane's.

**What reads that clock is an instrument in the scheduled lane under an authored ceiling of
5 seconds — one vault walk with headroom — and every reading carries the resolution it was
taken at, per leg.** `norn-host`'s settle suite runs the churn driver's whole roll of families
at the ≥5k profile, including family 4's schema-replacement leg, and times each leg from
its own final act to the derived store holding what a build from zero over the same tree
holds. The stopping condition is that full comparator and not a cheaper stand-in: a
flush's findings commit with its changeset, but the walk's prune takes stale findings only
at job end, so a clock stopped when paths and hashes agreed would systematically
under-report by that findings tail. Each poll
therefore asks the cheap census first and, once it agrees, reads the whole projection; a
read whose next read finds nothing moved is the confirming one, and what the clock stopped
on is then held to the projection the equivalence bar is taken over. **The clock stops
where that read began, not where it returned**, because a read observes the store as of
its start — so the several hundred milliseconds it takes to materialise a ≥5k projection
are the instrument's and not the subject's. The settle then lies between the start of the last
poll that found the store unsettled and that instant, and the reading is the top of that
window; how wide the window was is measured per leg and recorded beside the reading. **There is no second clock.** The entry leaves `Ready` for each polled
batch it takes in and returns to it when that batch drains, so it is already back at `Ready`
by the confirming poll and a duration to it would measure a `state()` call; what is recorded
beside each reading is the boolean that the attachment was publishing `Ready` at the poll
that confirmed the reading, one projection read and one poll gap after it — the churn left
no trust withdrawn at the settle. Readings are recorded as each family lands, and compared against
`SOAK_SETTLE_CEILING` only where one is authored. It stands at 5 seconds, three times the
widest leg of the calibration series rounded up to a whole second. **What that bar is, is
one census walk**: the instrument walks the whole tree to build the census its polls
compare against, and that walk is inside every reading, so the ceiling says the settle
finishes inside one vault walk with headroom: at 5 seconds the smallest regression it
catches is about 3.5 seconds on the slowest observed runner and about 4.2 on the fastest.
The constant's safety rationale states why three times the widest leg is the multiple. Deriving the census from the workload script instead of walking it is what sharpens
the bar, and re-authoring the value is part of that change. Setting the ceiling to
`None` for recalibration prevents the serving soak from qualifying. The test
requires an authored settle ceiling before it can report a passing run.

Rungs 2 and 3 are the **induced-failure suite**'s, whose fault lane runs in full
nightly/manual regression. The unreadable-document and unreadable-subtree lockdown
cases also run per PR in the focused macOS job. The table below is its contract —
each row an injection and the outcome required of it — and **every row of it is
reached**. Each condition is met by the production path it is stated over rather than
described to it: a **full disk** is the derived store's connection held to the page count
its database already has, so the heal's own increment meets `SQLITE_FULL` from the engine; a
**revoked permission** is a real mode taken away between two attaches, in the two shapes the
machine tells apart. A **document** whose mode is taken away is read by the heal and by
nothing else, so the heal's own open meets `EACCES` at a path the walk enumerated, on every
platform. A **subtree** whose mode is taken away is read by the heal's walk *and* by the
watcher backend that has to cover it, so which of the two meets `EACCES` first is the
backend's: a backend that covers a tree without reading each directory under it (FSEvents)
leaves the walk to meet the denial, while one that adds a watch per directory (inotify)
withholds coverage over the revoked subtree while covering the rest. The document
becomes a names-only row beside an unreadable-document finding, and the heal reaches `Ready`.
The subtree is withheld and marked by one unreadable-directory finding. Document rows beneath
it become names-only in the marking transaction, with no tombstones. Both doors reach `Ready`. In each case the condition is cleared, the vault is
demanded again, and what converges is compared against a derivation built from zero over
the same tree. The walk's open and listing fault stages also supply denial, path I/O failure
and process-resource exhaustion, so these cases can be constructed under root.

**A condition met by a process that dies is judged by the process that spawned it.** An
abort is the only thing that leaves a database the way a killed process leaves one — no
unwinding, no rollback through a destructor — so a tear is a child process that arms one
boundary through the fenced seam, attaches through the same production entry operations
every other case does, and never returns. Each arm **records the boundary it fired at**
before it ends the process, and the parent asserts on that record beside the state at rest:
what is left on disk cannot tell a hook that fired from a hook that was deleted, since a
heal with no tear point in it converges and satisfies every outcome the row states by not
having failed. The same discipline carries the effect surfaces `norn-fs` owns, where **three
sibling fault seams are each widened once, at their own boundary** — the write protocol's at
its five public entry points (stage, publish, confirm a landing, discard, empty folders), the
watcher's at watch establishment, the walk's at a walk's construction — under one feature,
read from the environment a process is started with. The write seam names every position apart: staging's
shadow create, write and sync, and publication's swap, unlink, respell, folder make, folder
removal, folder sync and cleanup. An arm selects a publication by ordinal — one count per
publish call in the process, across kinds, which confirming a landing, emptying folders and
discarding do not advance — and a foreign stage, armed only by ordinal, edits, removes or
takes the target through its folder handle after the root check and before re-verification,
so a foreign writer inside a publication is arranged rather than raced for. So process death
at each named position of a staged publication has a bar over what is at rest afterwards,
and refused watch
registration, a backend stream that fails or reports its path set lost, and a
synchronization boundary that never arrives each have a bar over what the subscription
reports. **The walk's seam carries the paging window's two outcomes at the production path**:
the lockdown suite starts a child armed at it and attaches a real host, so an entry that
vanishes between the listing and its stat is dropped from the page while the heal completes
and every other document derives. A stat denied at a listed `.md` name withholds pruning
at and beneath that name,
marks the document broken, and lets the heal reach `Ready`. A stat denied at another name
with no document row marks and withholds that directory range. Directory listing failures
likewise mark and withhold their directory, and the heal continues.
The paging bar distinguishes these path failures from process-resource failures, which
still refuse. **The watcher's bars are not rows of the table below**: what the *subscription*
reports is stated in `norn-fs`'s own suites — the in-crate cases over a real backend, and the
environment round trip that spawns a child armed through the variable — the way the write
kernel's full-disk row states where its own filesystem half is reached. What a host does with
the entry afterwards is the trust-transition suite's, and **every arm of it is now met at the
production path rather than against a fake, with two halves still resting on fake carriers**
— named at the end of this paragraph, and named again by the inventory rows that split them.
Four arms are met through the seam: `norn-host`'s lockdown suite starts a child armed at the
watcher seam and attaches a real host over a real backend, so a refused registration leaves an
attach that acquired nothing and waits for a new demand, a stream that ends withdraws trust
naming the backend and resumes only through a recovery demand, that same published cause
stands unchanged across hundreds of the dispatcher's own ticks — hundreds by the cadence,
with the host's own account of the polls it took required to show scores of them across the
stretch — with nothing scheduled against the coverage it says is gone, a backend reporting
its path set lost publishes the overflow and rereads the whole vault under coverage
that stays installed, and a synchronization boundary that never arrives leaves the attach
untrusted under an expired synchronization holding a store it opened and derived nothing
into. A stream that ends carries two of those rows because one condition owes two different
outcomes — the way back, and the way the entry stays — and an arm is a condition rather than
a case. **The fifth needs no arm at all**, so it is behind no feature and runs wherever this
crate's suites run: `norn-host`'s coverage suite removes a live vault's root directory, and
the real backend reports the root's own name vanishing, which withdraws trust naming that
root and prunes nothing — every derived row stands at rest with no tombstone beside it, where
a host reading the removal as ordinary editing would prune all of them; the tree is then put
back and demanded again, and the entry reaches ready over the recreated root and converges on
a derivation built from zero over it. **The two halves the fake rows keep** are a rescan
delivered after coverage ended — the production seam holds one stream answer per
establishment, so a second answer on one establishment is unreachable there — and the alias
reclassification a lost root raises, whose duplicate-root park stands in front of the trust
state the production case reads. Both seams append to one record file, told apart by the
`seam` field a record carries, and **that file sits outside every watched tree**: it is
written while coverage is live, so a record file inside a
vault or in a vault's own parent is a filesystem change the watcher reports back into the
batches a case is judging.

| Injected failure | Required outcome |
|---|---|
| Process killed mid-increment | **Handled at rung 2.** **The changeset is the unit of atomicity**, and an increment is one or more of them: a changeset lands whole or not at all, so a process that dies inside one leaves the store holding no part of it. A heal-scale increment is chunked into separately atomic changesets, so a tear between two of them leaves every chunk that committed and no part of the one in flight — each generation whole, the vault's coverage short. Either way the work the tear lost returns through the attach heal's ordinary content-hash comparison. One flush is a changeset and the findings its act derived, in one transaction, so no tear lands between a row and what is wrong with it: a tombstone where a quarantined path had a row, and the derived row where a document read without its frontmatter, commit with the finding beside them or not at all. Link-health re-decision rides that same transaction ([ADR 0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md)): the store re-decides every link the changeset reaches after its entries are written, so a tear anywhere inside the re-decision rolls back with the rest of the changeset and leaves the findings that stood before it. **The state a tear leaves is the pending maintenance, at rest in the rows themselves**: no pending-work table stands beside the store and none is owed, because what the tear leaves demands its own re-derivation and the next heal that reaches it converges the pair. What a tear leaves is recovered by that content-hash comparison; three further signals in the rows' own state cover what a committed quarantine, broken document or schema re-pin's discard leaves, and all are read without an edit to the file: a markdown place inside the vault's membership holding no row is re-derived unless the content finding standing there was judged over the bytes it now holds — the hash that says so commits in the finding's own transaction and is ended with it, a re-pin's discard included — so every quarantined path a tear or a re-pin left unjudged is read again; and a row asserting an absent frontmatter projection beside a nonzero count of frontmatter-scoped diagnostics, with no document-scoped finding standing at it, is re-derived on an unchanged content hash — which is every degraded document standing bare; and a names-only row with a NULL content hash matches no bytes, so a document that reads again is re-derived even at identical bytes, while one that stays broken writes nothing. A tear before commit rolls the changeset back to the committed state that preceded it: a path the lost act would have created keeps no row and no finding, and a document it would have updated or killed keeps its previous row and findings. Until the next heal over those paths the store trails the vault's files across that window — bounded by heal cadence, never permanent. The subject-axis prune of [ADR 0046](decisions/0046-one-unreadable-path-never-breaks-the-vault.md) runs at the job end that follows, and a tear before it leaves exactly the state a heal that never pruned leaves — reached, as every stale finding is, by the next walk whose clean scope covers the place. All three tears are injected: inside one changeset, at a chunk boundary, and the instant a flush's act commits. The last is stated over both finding scopes — a tombstone where a quarantined path had a row, and a degraded row — and over a rule finding beside the row whose edit breached a schema rule, and asserts that each finding committed beside its row, and that the next heal, with no edit to either file, commits no changeset and upserts no document, leaving the degraded row's content hash and generation where they stood. **A from-zero build judges link health once** ([ADR 0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md)): no changeset re-decides during the build; after the walk, every stored link is judged once in committing chunks. A kill during the judgment leaves the mark, so the next open rebuilds from zero. **A tear inside a from-zero build is never resumed**: the full-text triggers are absent during construction, and the store carries its under-construction mark until step 5's closing transaction installs them and clears it, so a process killed before that commit leaves a store the next open rebuilds from zero with a new epoch, while one killed after it leaves a finished store the attach heal converges. |
| Disk full | **Refused at rung 2.** The increment cannot complete, the entry stays untrusted, and the request refuses saying so. The row is stated over the **derived store's own writes**, which is where a rung meets a full disk; a disk that fills under the write kernel is the same condition with a different required outcome — while staging, or in publication before the rename or the unlink, refuse and leave the target alone; after it, report the target landed with its folder sync not durable, never as a write that did not happen — and is reached in `norn-fs`'s lockdown suite rather than here. |
| Permission loss on vault paths | **A document is marked broken at rung 2:** a names-only row and an unreadable-document finding; nothing derived from unread bytes is kept. The heal reaches `Ready`, and the document is re-derived when it reads again. Its name row is not pruned and no tombstone is written. **An unreadable directory is withheld and marked at rung 2.** On a backend that adds a watch per directory, a denied child withholds coverage there alone while every other edge stays covered. The walk files one unreadable-directory finding and clears document rows beneath its own spelling in the store's filesystem path order to names-only, preserving spelling-side findings. Readable case-twin siblings stay untouched on a root that tells case apart. Link probes and re-decision still use folded comparison keys. No row is pruned and no tombstone is written. Either directory door reaches `Ready`; access restoration requeues the directory, restores coverage and re-derives its rows, even at identical bytes. |
| A document norn cannot decode | **Quarantined at rung 2.** The document yields no facts, a finding names it and the cause class — withheld while a readable document stands at its rendered spelling — the heal keeps going, and the entry reaches `Ready` serving every other document. |
| A document whose frontmatter block is read by nothing | **Degraded at rung 2.** The document keeps the row the act could derive — identity and body facts, no frontmatter projection — and a document-scoped finding naming the cause stands beside that row until an ordinary re-derivation finds the block readable. |
| Corruption injection | **Handled at rung 3.** The database is discarded and rebuilt — by the open where the corruption is in the store schema, and by the host's rung-3 leg where a warm read, a warm write or the scheduled verification is what met it. **A rung 3 that cannot write the database it discarded to is the one state above the top of the ladder**, and the required behavior there is to give the entry back rather than to climb again: the store schema's own statement list types a corrupt database as damage at the statement that met it, the rung releases coverage, the store and the maintainer lock in that order, and a later attach is free to take the vault on. |
| Stale store schema (DDL fingerprint mismatch) | **Handled at rung 3.** Pre-release — which is what the suite asserts today — a fingerprint mismatch means the DDL was edited, and the database is discarded and rebuilt. Once the first release freezes a migratable baseline, store schema *evolution* becomes the migrations pillar's job, and rung 3 is reached by a store schema that is damaged rather than merely out of date. |

**Refusal is resolution.** Rung 3's last trigger reads "any state the lower rungs cannot
resolve", and a transient environmental failure does not qualify. When the derived disk
is full or the environment as a whole fails, refusing and leaving the entry untrusted *is* the lower rung
resolving the situation correctly: the environment is broken, the stored state is not, and
discarding a sound database would destroy work to fix nothing. **Rung 3 is for damaged
state, never for a hostile environment.**

**Enumeration and open are two observations of a moving vault.** A heal walks the tree and
then opens what the walk named, and a foreign edit can remove or replace an enumerated path
in between. That window is ordinary churn rather than a broken environment, so it converges
instead of refusing: the answer is the one a walk begun now holds, and it is one answer for
a name that was deleted and for a name that a directory, a link or a pipe took — no document
is there, so the row standing at it is pruned and nothing is derived for it. A document
open, fstat or read that fails at its path marks that document broken and continues.
A directory open or listing path failure marks the directory and withholds its range. A denied
folder component answers that folder, including a contained document open beneath it.
Process-resource failures still refuse.

**A dot-led name is no part of the vault.** Obsidian ignores every file and folder whose
name leads with a dot, and so does norn: the walk states the outermost dot-led name on a path
as one root it does not enter, the watcher drops every event beneath one except an event at
or above a control file it was given (the host gives it `.norn/config.toml`, so a config
change still reaches the host), and a plan that creates or moves a document there is
refused as a place the vault does not read documents at. So `.git`, `.obsidian`, `.trash` and a dotfile document hold no document, no vault file
and no link target, and no read answers one. The `.norn` control files are read by their
own paths and are not documents. `.norn/tmp` stays a mechanism root of its own, so an
explicit reach beneath it answers that root rather than `.norn`.

**The walk's own windows converge on the same answer, and there is more than one of them.**
A walk observes a name several times before it is done with it: the listing that names it,
the stat of the name that listing returned, and the open or the link read that follows that
stat. Another writer can act inside any of those pairs, and one doctrine answers all of them
— this walk read nothing at that name, which is what a walk begun now holds there too. An
entry unlinked between a listing and its stat reaches it, an entry whose *kind* changed there
reaches it, a directory removed or replaced between the page that listed it and the descent
that would enter it reaches it, and so does a link that stopped being one before it was read.
The descent is the widest of them: a page is stat'd whole and hands its entries out one at a
time, so a directory late in a page is opened only after every earlier entry — whole subtrees
included — has been read.

**A name reached that way is stated, never passed over in silence.** The walk yields it as a
root it read nothing under, the same notation it yields for a root it deliberately does not
enter, and the heal reads the reason rather than the notation alone. The two axes part
there: the rows stored beneath it converge on what a walk begun now holds — no document is
at that name, so they are pruned — while the findings under it stay **withheld**, because
nothing in this job read a place under a name it never entered, what is at that name now is
a question this walk never asked, and a job that took them would be claiming an enumeration
it never made. **A root the walk deliberately does not enter is the other answer**, and the
two axes converge together there: an exclusion root, a mechanism subtree, a dot-led name, a
shadow basename, a link, a device-like entry, a name below an entry the walk reads rather than descends into —
each is a fact about an entry that stands, so a derivation begun from zero over the same
tree refuses it the same way and holds nothing beneath it. The findings under such a root go
the way the rows go, on the job's own schedule: the rows die inside the prune's increment and
the findings are taken once every scope of the job has run, so a process killed between the
two leaves rows pruned and findings standing — which the next walk that enumerates their
places takes, by this same rule. What stands at the name now, where an edit
replaced it rather than removing it, is a change of the vault's own and nothing here
describes it. A page holding a vanished name still covers the run of names it listed, so the
rest of the directory is paged exactly once and no name between that one and the page
boundary is hidden by it.

**A path failure is not evidence of deletion.** A document whose open, fstat or read
fails becomes broken. A stat denied at a listed `.md` name takes the same document posture,
with pruning withheld at and beneath the name. A stat-denied name holding a document row
takes the document posture too. Other stat-denied names take the directory posture. Directory
open and listing failures mark that directory; a failed folder component marks the folder.
A path failure inspecting a symbolic link or its in-vault target refuses it as unreachable
and the walk continues. The filesystem seam classifies `EMFILE`, `ENFILE`, `ENOMEM`, `ENOBUFS`
and `EINTR` as environmental, for retry or refusal. Every other errno at a path,
including `EACCES`, `EPERM`, `EIO` and an unknown errno, is a path failure. The existing
no-document answers stay unchanged: `ENOENT`, `ENAMETOOLONG`, `ELOOP` under `O_NOFOLLOW`,
`ENXIO`, `EOPNOTSUPP` and `ENOTDIR`. The vault root's own open still refuses when the root
is gone or unopenable. The paging-stat, document-open and listing fault stages pin these distinctions
at the production path.

**Quarantine is per document; refusal is per vault.** See
[ADR 0046](decisions/0046-one-unreadable-path-never-breaks-the-vault.md), which
supersedes ADR 0023. A document norn can derive nothing from — path bytes that are not
UTF-8, a path spelling the document-path grammar refuses, or a body that is not UTF-8 — is
a fact about one document rather than about the vault, so it never withdraws the vault.
The rung-2 heal skips its facts, records a finding naming the path and the cause class —
withheld while a rendering collision stands, as below — and keeps going; the entry reaches
`Ready` and serves every other document.
Every rung-2 path answers the three cause classes the same way: the full tree heal, a scoped
subtree heal, and the warm scoped increment. A dirty **directory** whose own spelling the
grammar refuses is a spelling refused for a backslash, a control byte or bytes that are not
UTF-8, which spoils every path beneath it too, so no document under it is storable and there
is no row to prune; the warm path reads what is under it and quarantines what it finds. A
spelling refused only for the stem its leaf reduces to, such as `..md`, leads with a dot, so
it is a dot-led name the walk does not enter and holds nothing.

**A document a heal cannot open holds names alone.** Every broken document has the same
state, whether read before or never read: path, suffix key, path key and admitting segments
remain. Its `content_hash`, `byte_length`, `body`, `body_hash`, `body_offset` and frontmatter
are `NULL`, and its diagnostic count is zero. Fields, headings, blocks, links and tags are
deleted. The increment discards every finding at its subject and the link-health findings
its outgoing links held. Exactly one document-scoped `document/unreadable` finding stands,
with Error severity and the machine's cause as detail. The row change and finding commit
in one changeset transaction, retaining the row's id and restamping its generation. With no
row, the act writes a names-only birth through the ordinary name keys and admitting writes.
An unopenable file whose spelling the grammar refuses is quarantined by spelling instead.

The name still resolves, including links to it. Anchors into the document are unjudged,
its outgoing links and the backlinks they gave other documents disappear, and field, tag
and link Find predicates no longer match it. A path-only Find still lists it. Link health
is re-decided over its changed facts and touched keys in the same transaction, never over
the whole vault. A still-broken row costs one open attempt per enumerating heal and zero
writes or findings lookups. A cause change is not refreshed until the document reads or
the schema re-pins. Deleting it records a tombstone without a hash, and a live-hash lookup
never returns it. A document that reads again is derived from scratch, even at identical
bytes, so its findings and facts converge to a build from zero.

**A document whose frontmatter block is read by nothing degrades rather than quarantining.**
A block that never closes, a block that is not well-formed, and a block past the authored
`FRONTMATTER_MAX_BYTES` bound are one situation under three causes: the block is unread, so
the document's fields are unknown rather than empty. The act derives what it could — identity,
body, headings, links, body tags — the frontmatter projection is absent, and a
**document-scoped finding** naming the cause stands at the document's own path, beside its
row. Where the body starts differs by cause: a closed block bounds its own bytes, so an
oversized or unreadable one is skipped and contributes nothing, while an unclosed one bounds
nothing and the document is body from its first byte — the links, headings and tags written in
the lines that opened like a block are read as the document's own. The bound still refuses
the block whole and nothing is truncated; what the refusal produces is that row and that
finding rather than a removal. The finding closes on the ordinary derivation that finds the
block readable again, so a document edited across the bound or across a typo moves its
finding and never its row.

The store holds only representable truth, so a document that stops decoding **loses its store
row**, and the finding is where its absence is stated. The row's death is recorded with the
quarantine provenance, which says the derived row died and the file did not; a prune or a removal
would say the path left the vault. **A body quarantine is judged once per bytes**: the hash of the
bytes its finding was judged over is recorded beside the finding and ended with it, so a reading of
those same bytes — a heal, or a watcher's late or repeated report — concludes what already stands
and writes nothing, as a matching row hash does. A quarantined path is filed under the path the vault spells it,
and under a rendering of that spelling where the grammar admits no such path. **A rendering names
a place, never an identity**: no document is *derived* under one, though the vault may genuinely
hold a document whose own name is that place. That collision is one key holding one row, and the
**document wins**: while it stands there, the quarantined document's place-scoped finding is
withheld rather than filed over a readable document, so for as long as the collision lasts nothing
records that the quarantined document cannot be read. The trade is deliberate — a finding at that
place would call a document that derived unreadable — and **the heal that removes the colliding
document is the one that clears it**: the deaths that free rendered places send the heal back,
after its last increment, to read the roots those places sit under, and every refused spelling
those readings meet is quarantined then. Waiting for a demand or for unrelated work to reach the
quarantined path is what that revisit exists to prevent.

**Findings carry two scopes, and one thing separates them: whether a document row at the subject
withholds the finding.** A **place-scoped** finding — every quarantine and every unreadable-directory finding — says no document is derived
at its subject, so a readable document standing there withholds it, as the collision above does. A
**document-scoped** finding — every unread block and every unreadable-document finding —
is about the document derived at its subject, so the row standing there is what it describes and nothing withholds it. A kind says which it is,
in the same registry that spells it, so a producer recording one and a client reading one read one
answer. **A finding a producer records replaces the findings it re-derives and no others, and the
unit that carries that scope is the finding rather than the job.** What a quarantine replaces at
the place it is filed at is decided by what the act that derived it read. An act that read a path
and opened no bytes — the revisit, the sweep of a root the grammar poisons, a dirty path the
grammar refuses — concludes what a spelling alone decides, so a quarantine about the document
standing at that place is left where it is. An act that opened a document's bytes and refused them
concludes what those bytes say, so the findings about the refused spellings rendering onto the
same place are left where they are. Each side is the causes it can conclude, read off the cause
the finding states, so neither side can take the other's work without re-deriving it. **One
discard still takes a place whole, and what licenses it is one reason per scope**: the increment
runs it once per changed path, because a change that writes a row there ends every place-scoped
finding at that place — none of which anything could read for as long as that row stands — and
takes the document-scoped ones the act that wrote the row concluded by reading or trying
to open the document. Recording follows the increment inside one flush, so concluding and refiling is one act: a block
still unread is stated again where it stood, and a block that reads is stated nowhere. **A finding
whose subject the vault no longer holds is reached by neither side, so the walk that enumerated
its place is what takes it.** Nothing reads a path that left, so no act re-derives at its place
and no discard reaches it — and a walk that enumerated a scope cleanly knows something no act at a
path does: that nothing under that scope stands there at all. So a walk ends by taking, on each
side, the findings whose subject its own scope holds and that nothing it read concluded — the same
scope, at the same job end that files what it did read — after that filing, so a place the filing
reached is not taken — on the axis the rows are pruned on. The prune is its own recording, one
discard per subject and side rather than part of the filing's: a tear before it leaves exactly the
state a heal that never pruned leaves, and a tear partway through leaves some discards made and the
rest standing, which the next covering clean walk converges.
**What licenses that is enumeration, or a refusal that stands, rather than absence.** Three things
withhold it, and each of them leaves the finding standing: a failure of the environment
ends the job ahead of its own prune; an unlistable directory or a stat-denied name withholds
pruning at and beneath it, clearing the directory range to names alone when first marked;
a root the walk read nothing at and cannot state a standing refusal for — a name
that vanished inside one of the walk's own windows — covers the places beneath it, so a finding
under a withheld subtree survives whatever else the walk read, and covers every marker-carrying
place in the job where the vanished root's own spelling the directory grammar refuses, since such a
root addresses no range of stored paths and which of the places it hid is unknowable from outside
it; and a place is named by every spelling that renders onto it,
so a walk rooted below that place's deepest unrendered ancestor read some of those spellings and
never the rest and concludes nothing there. **A scoped leg told about a refused spelling reads
its place instead**: a report names one spelling and the place is named by all of them, so the
leg lists the folders along the place's path — the deepest one spelled as written, and one per
candidate at each marked segment — and files every spelling it finds there, the first replacing
what stood; where it finds none, the place's spelling findings end. **The same reading concludes
the place's unreadable-directory mark**, which files at its folder's own place and so is named by
every folder rendering there: where none of them is a folder the walk cannot list and no folder on
the way hid any, the mark ends, unless the job filed it. A report does not say what the
path was before, so every refused spelling it names has both its own place read — a name that is
no refused Markdown file only where a mark stands there — and, where its
spelling addresses no range of stored paths, the places beneath its rendering, found from the
spelling findings and marks standing there. An admitted name reported where a mark stands has its
place read too, since the name is the one spelling of that place: a regular file there ends the
mark, as a folder that lists again does. That covers a refused spelling that is edited, leaves, becomes a folder or
stands refused, and a refused folder that leaves, loses a file, becomes a file or stands refused.
A reading costs the folders along one path, each listed once per job and looked up by the segment
its names render to, and never a subtree. A folder it cannot list or search is passed over as the
vault heal passes over it — the spellings beneath it are stated nowhere, and a build from zero
marks the folder instead — and a reading that reaches no spelling while a folder hid some concludes
nothing, so the place keeps what it holds until the folder reads again. A walk rooted below an unrendered ancestor that a real
folder's own marker-carrying name puts above it concludes nothing at the places there either, so the
leg reads those places the same way: its own place where a mark stands, and the places beneath it
found from the spelling findings and marks standing there. A scoped merge or prune rooted there (`heal_subtree`) still acts on part of such a place: it files only the spellings it walked, and its first record replaces the place's spelling side, which may drop a colliding refused sibling's finding (not confirmed by a test) until the next vault heal — an accepted limitation. **The content finding is the exception**: it is filed only at a spelling the
document grammar admits, which renders onto itself, so it is about the one file spelled as its place
is. A walk whose scope reaches that spelling, withheld nothing over it and filed no content finding
there, because it found the document gone, ends the content finding there and no other, so a deleted document whose own name or folder carries the marker converges at
the deletion's own scoped heal, during a from-zero build as after it. The collision is where the sides tell apart most
clearly — the document whose bytes were refused can leave while a refused spelling still renders
onto its place, and the walk that still reads that spelling ends the content findings there and
leaves the spelling ones. **A
document-scoped finding is converged as a pair with the row it stands beside**, because a
hash-authoritative walk reaches it no other way: a place-scoped finding sits where no row does and
so is read on every walk, while a document-scoped one sits where a row does and would be reached
only when that document's bytes moved. A vault-schema re-pin discards it, which would leave a
row asserting an absent frontmatter with nothing saying the fields were never read. So the row states
its own defect — an absent frontmatter projection beside a nonzero count of frontmatter-scoped
diagnostics is a block nothing read — and the walk re-derives such a document when no
document-scoped finding stands at it. That is one indexed findings lookup per defective document
per heal. A broken row holds no content hash, so it matches no bytes: a successful read
re-derives it, and a failed read of a still-broken row writes nothing. The missing-finding
lookup for an unread block skips these NULL-hash rows. A converged vault with no broken
path runs no new statement or lookup. **The revisit
is opportunistic, and it is owed once per heal rather than once per removal**: its increments are
already committed, so a directory it cannot open ends that root's reading rather than refusing the
heal, and a place left unread that way keeps its finding withheld until a later heal reads it
again — the same honesty the paging window above states, for the same reason. Recovery needs no
second mechanism: a document that reads again is an ordinary derivation, and the increment's own
findings discard takes the finding with it.

Refusal stays for failures of the environment as a whole — a schema that
will not read, a store that will not open, a vault root that is gone or unopenable,
and process-resource failures. A path's own failure is marked and withheld as above.
Widening quarantine past the
undecodable-document class would turn a broken environment into silent data loss, which is the hazard refusal exists to prevent.

**Cold is a state of a vault entry, not a code path.** There is exactly one attach seam and
both kinds of host (explicit and auto-launched) use it, so "cold" names rung 2 running on first touch — not a separate
code path with its own behavior.

### 3. Raw-SQL acceptance

**The store schema is the domain model at rest.** Reads compile wire params to SQL and let SQLite
answer. There is no repository tier and no domain-object hydration between the query and
the rows.

The acceptance contract is a fixed set of query shapes, each carrying timing bars, an
`EXPLAIN` assertion **against the builder's actually-emitted SQL**, derivation counters, and
memory:

- count-by-field
- suffix / stem resolve
- links-to
- predicate + sort + page
- findings-for-path
- full-text match

Vector-nearest is not in this contract: vector state is a lane-2 engine's sidecar
concern ([ADR 0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md)), so
semantic search is answered by the engine over its own database, not by a store
read builder.

Warm requests assert **zero** derivation counters. `EXPLAIN` gates run against emitted SQL
specifically, because a gate against hand-written SQL tests a string nobody executes.

The contract is stated whole and filled shape by shape, as each builder lands. The seam an
`EXPLAIN` bar is taken through exists — `norn-store` hands out the plan SQLite reported for
a statement it emitted, because a plan cannot be taken by a crate that may not reach the
database, and beside the plan every column the statement reads, which SQLite's authorizer
reports while the explain is prepared and a plan never names — and, beside the statements
the read builders below name, fifty-six named statements carry a plan bar through it:
suffix candidates, findings in a class, the path- and subject-scoped findings
discards — the path discard an equality seek of the path-key index, and the subject discard
in both the whole form and the form narrowed to the kinds a producer re-derives — the clear a schema pin runs over the field projection's typed values and the clear
it runs over the folds of the keys a schema declares `tags` or `link`, the page
a walk reads its scope's unaccounted finding subjects through, the ordered document page a
heal merges its walk against, the seven enumerations a caller drains a whole pillar through —
the findings table, the tombstones, the content-quarantined places' hashes, the stem trigram
index, every row's stored suffix and path comparison keys, beside
the path that has to produce them, the vocabulary the full-text index holds, and the rule
sets the findings cite — and the two drains a lane-2 consumer
([ADR 0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md)) reads change through:
the live document rows, and the recorded deaths — and the thirteen keyed point reads: the
document row a path stands at, the row a facts snapshot opens on and the six fact reads
keyed by the row id it found, the death recorded for a path, the findings recorded about
one, the hash a content-quarantined place's finding was judged over, the pinned vault-schema
projection, and the store's last committed write generation —
and the four chunked reads every findings read collects each finding's candidate head,
class memberships, path keys and cited rules through, a chunk of finding ids at a time — and the fourteen
statements the link-health judgment runs, eleven of them inside every changeset's
re-decision: the links it judges beside their keys, selected six ways — by the documents
holding them (the read door's selection, which no changeset runs), by every stored link
in binary document-path and ordinal order, by the write that
stamped their documents, by a class their suffix keys fall in, by the path key they spell,
and by the row ids of the links a page of discarded findings was about, the write's, the
class's and the path key's a page at a time off a driver that runs once as the outer loop
and is never materialized — the head of what each distinct key names and the total
of each head that filled, the suffixes naming the candidates its findings carry, whether
the one document a link names holds the place its anchor names, which of a chunk of the
changed classes and path keys a link or a finding is held under, a page of the findings
standing under a class beside the link each was about, and the discard of such a page by
finding id, and the complete judgment's discard by fingerprint, path and ordinal
through `findings_one_per_link` — and the three full-text construction statements:
the last id in a batch, the batch insert from stored bodies, and the remaining-id probe,
all seeking document ids after the committed cursor — and the four document-step reads: the content and structure queues seek TEMP stage/document progress and each document by id, a selected structure input seeks its path and TEMP progress, and frontmatter tags seek document/ordinal order. Each chunked read is barred at every chunk width a read emits, taken of the
statement that binds exactly that many ids, with no full scan and no sorter: the three detail
chunks as an equality seek of their table's primary key on the finding id, and the rules
chunk as a seek of each finding and of its rule set by row id. The forty-first name carries
the write path: a registry of the statements the write path prepares — the increment's
document upsert, fact discards and inserts, document delete, tombstone record and row probe,
the findings writes, the probe and insert of a rule set, a finding's rule citation, the
collection of a rule set no finding cites any longer, the record of a content-quarantined
place's hash and its end, the write generation's increment, the
pinned-scalar upsert and the discard a schema pin runs over findings stamped under another
fingerprint — which is the one place those statements' text is spelled, so a bar over one is a plan of the SQL the increment executes, and the census
a bar walks is declared with the enum, so a variant cannot be left out of it. The registry holds
the write statements no other explained statement names; the increment's remaining statements
(the findings discards, the pinned-scalar read, the link-health re-decision statements) are
explained through their own variants, and the increment prepares its findings discards from a
closed set rather than from text. Each is barred to scan no table, and each keyed one (the fact
discards, the document delete and probe, the rule-set probe, the citation's read of its
finding's key by row id, the rule-set collection, the record of a content-quarantined place's
hash, which probes for a document row at its place, and its end, the generation increment,
the stale-finding
discard as two open ranges over the fingerprint) to seek its table by the constraint it binds,
with a negative control for each half. The first-level foreign-key actions a plan reports are searches
of the child tables and sit under the no-scan bar, so a cascade that falls to reading a child
table end to end fails it; their seeks are not asserted positively. Most inserts report no
search, so for them the bar is the universal one and cannot fail. A plan does not report
trigger work or a cascade below the first level, so neither is covered, save the two trigger
bodies the registry spells — the rule-set collection and the end of a content-quarantined
place's hash — whose bars are plans of what those triggers run. The verification reads
that scan by design (the integrity check and the derived-rows digest) are not write-path
statements and carry no bar.

A point read is barred harder than a page, because a search is not a point read on its
own: a range over the same index reports the same step, so each of the thirteen is judged on
the **equality constraint** its seek carries as well as on the index it runs through. Four
assertions hold all thirteen: it never reads its table end to end, it searches that table, and
the step that searches it runs through the named access and carries the equality
constraint. Nine name a declared index. The pinned-schema read, the write-generation read,
the field-row read and the content-quarantine hash read each seek the primary key of a
`WITHOUT ROWID` table, which SQLite
reports with no index name, and the bar names that access as the primary key. A fifth
assertion, that it builds no temporary B-tree, holds the other twelve and not the findings
read, because the findings read states an order — generation, then row key — that no index
over that table holds; the other twelve state an order their own index already gives them.

The typed-value clear is stated over the typed index's own partial predicate, so that index
holds exactly the rows the clear touches, and the bar is that the clear reads that index and
never the table: a pin costs the typed values the store holds, not every field row.

The document page and the finding-subject page are barred in the same terms, because a page
is judged by what it reads before it returns its first row: the cursor is a bound on an
index rather than a test applied to rows already read. The document page seeks the index
that holds the order it states — the unique path index where the vault compares bytes, and
an index declared under the same ASCII fold where the vault folds case — in all three
scopes and both orders, and never sorts. The finding-subject page seeks the same way: the
findings path index where the vault compares bytes, and a findings index declared under
that ASCII fold with the bytewise tie-break where the vault folds case, so in both orders
its cursor and a bounded scope's range are the seek. A page costs the findings its scope
holds, never the findings table: a scoped heal pays for its own dirty paths whatever the
vault's defects elsewhere, on either root. It never reads the table, never sorts, and
seeks the document the place may hold once per row. The page states the order of the index
it seeks, bytewise or folded with the bytewise tie-break; its callers read it against
their own sets and need only that order to be total.

The five enumerations carry the bar their shapes admit. Each reaches its first row without
a full scan and without a sorter, over a column whose order is total, so a drain of a whole
pillar is a walk of an index rather than a re-read of the table per page. The four over
ordinary tables also name what they seek: the findings page searches `findings` by the row
key its cursor is, the rule-set page searches `rule_sets` by its row id, the tombstone page
seeks the unique path index that orders that pillar, and the suffix-key page seeks the unique
path index over `documents` and reads the key column off the row it reached. The vocabulary page reads a virtual table, where a module
reports the index it chose by number and never by name, so what is barred there is that a
bound reached the module at all — an unconstrained module reports the pair `0:` and is a
read of everything.

The move-following reads name three statement shapes: the tombstones a wikilink suffix
names, the deaths at an exact path, and the live documents holding a content hash. A
tombstone stores the normalized suffix and complete path keys computed by
`DocumentPath`. `tombstones_suffix_key` and `tombstones_path_key` are partial indexes
excluding quarantine deaths, whose files still stand on disk. Both run on to `path`, so
bounded reads name matching deaths in path order. Suffix ranges and complete-path equality
use the comparison key on every root; neither consults filesystem case behavior.
The holders read seeks `documents_content_hash` over `(content_hash, path)`, so the holders
it names come in path order without a sort. Each read stops at two rows, which is all a follow decides by: one, or more than one. A rebuild
from zero records no tombstones, so a store rebuilt under a new DDL fingerprint or
derivation version has none to follow. The death prune keeps, for every link holding a
`link/broken` finding, the at most two deaths these reads return for it, and removes any
other death lane 2 has read ([ADR 0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md)), so for a link that stays broken these reads
answer as they would with every death kept. The repair planner reads them to follow a broken
link through an out-of-band move, and the death prune reads them, through the same routine,
to learn which deaths a broken link keeps.

The repair advisory reads name five statement shapes: the first and the next distinct
key, seeks of `document_fields_presence` from a key bound; one key's value types, a seek
of `document_fields_value_type` at the key; and one key's containers, an ordered merge
of three container seeks of `document_fields_presence`. A near-duplicate group's
documents use one such ordered merge per spelling, merged in path order on the host
so no statement grows with the group. Each carries a plan bar against a
full scan of `document_fields` and a temporary B-tree, naming the index it searches, and
the repair census holds every statement an unnarrowed `Host::repair` runs to its bar. A
rule's first match runs find's own statements.

The two change-feed drains carry the strongest bar of the set, because their indexes were
declared to admit it. Each is a generation-ordered walk of an index that carries every
column the page projects — the fingerprints on the document side, the last content hash on
the death side — so the plan is a search of that covering index with no read of the row
behind it and no sorter, and a consumer draining the whole feed walks the index once rather
than once per page. A covering index read end to end is still a read of the pillar, and the
scan bars say so, so a drain that lost its seek fails whether or not it kept its index.
Their cursor is composite — `(generation, path)` — because one changeset stamps every row
it writes with one generation: a generation alone names a set of rows rather than a place
inside it, and a drain that stopped inside a changeset would repeat it or skip the rest of
it. A cursor is valid within one store epoch and only while its consumer has read through
the **death floor**, the highest generation of any death the death prune has removed, which
store meta records in the death prune's own transaction
([ADR 0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md)). A
consumer that has not read through it reconciles against current state, as after an epoch
change. The reconcile records the write generation its first page read, never starts over
because of the floor, and on completing records that generation itself as read through; one
that completes with the floor above it reconciles again. A store reading carries the floor beside its epoch and write
generation, read in the same snapshot, and freshness and a search margin judge the engine's
read-through generation, which counts its death cursor as well as its completed drains,
against the floor that snapshot held. A death-prune unit takes no write generation, and one
that raises the floor records the store reading a status judges against.

A plan does not say which of two candidate bounds a seek took — a scope's floor and a
cursor report the same plan text — so every paged statement carries one further bar, taken
over the emitted SQL rather than its plan: the cursor is the coalesced floor's first
argument. A composite cursor is the same rule over a pair — the floor is a row value and
each half of it coalesces, so the cursor's generation is the first `COALESCE`'s first
argument and its path is the second's. It pins a spelling rather than a cost. A find page
reports a per-statement work count — `FindWork`'s full-scan, sort and VM-step readings,
summed over the page statements it ran — but the change-feed drains report none, so for a
drain this bar is the strongest one available.

None of those is a query shape's bar. **The predicate + sort + page shape has a builder**:
the find builder compiles a request's conjunction, order and page bound into statements a
read snapshot runs, and names them in an enumeration of its own under the same discipline —
twenty-one statements and fourteen filter shapes, each explained as the find ran it (the text and
values the one site that runs a find's statements recorded) on the read-only connection,
each carrying a plan bar with a negative control run against it, and a census that holds
every statement slot and every filter slot to exactly one bar. The pinned fingerprint is read by
the statement that establishes the snapshot, not by one of these. The statements are the path
page, a seek of the case-insensitive path index in either direction; a field sort's two sections — the valued section, a seek of the raw or the
typed order's least-value marker index from a `(value, path)` position, and the missing
section, a walk of the case-insensitive path index from a path position that probes each
document's marker row; the known-key probe and the field-universe walk, both reading the
presence rows alone;
the bare-directory probe, two seeks of the path index the root's order selects —
`documents_path`, or `documents_path_nocase` where the root folds ASCII case; the match probe, one read of the
full-text index through its `MATCH` selection, which is where a query the engine cannot
parse is met before the page runs; and the hydration of the rows a page returns — the
document rows by id, each projected nested collection's head and total by its
`(document, ordinal)` index, and the findings column's head and total by `findings_path` at
each row's path and the active fingerprint, the head in `(position, kind, id)` order, with the candidate heads and classes of the
findings it kept by their primary keys and the rule sets they cite by the sets' row ids; and the reads that resolve targets — a class's head
and, where the head filled, its total, each a seek of the suffix comparison key, run
for a get's target and a links-to part's target; what every link a page carries names, one
statement over the link index's keys, each distinct key read once, a suffix key's class a
seek of the suffix comparison key and a path key's documents a seek of the normalized complete-path index; and every candidate's minimal disambiguating suffix, one statement whose
each spelling's range is the same seek stopping at its second member — so a page's links
and candidates cost a fixed number of statements, however many there are; and the
offset-spelling probe, two seeks of `document_fields_offset`, one at each spelling, run once
for each key with a dated order the request sorts, groups or compares by; and the two reads a
page's drive makes, below: a part's count, of the distinct documents among the rows of the
part's own index seek, stopped one past its cap, and the vault's span, its greatest document
row id. **A comparison
that read an unstated offset as zero against a stated one is advised**: an answer carries a
mixed-offset advisory, once per key and place, where its order, its grouping or a comparing
part met both spellings. The advisory speaks for every value the key holds in the snapshot,
not for the page, so it may stand beside rows that all write one spelling, and it is never
silent where such a comparison decided the answer; a part that matches nothing empties the
answer without comparing, and no advisory is raised beside it; and it costs one probe per
compared dated key. Every builder that compiles a conjunction raises it through the one read
machinery. **A part on a predicate key outside the field universe matches no document**, on
every builder that compiles a conjunction, as a part that cannot be applied does: a key neither
declared nor carried by any document is read as a likely misspelling and not applied, so a typo
never widens an answer, an absence or an inequality included, which over such a key would
otherwise match every document; the answer matches no document (a page holds no row, an
ungrouped count tallies zero) beside an in-band report naming the key and the keys near it. A page with no filter reads its order index in page order, and
sorts nothing: the path page and a field sort's valued section seek it and stop at the
page's bound. A field sort's missing section passes every document that carries the key to
reach one that does not, so an ascending first page, which reads the missing section first,
costs a walk proportional to the documents carrying the key where few or none miss it. A
drain pays that walk at most twice, because a page reads one row past its bound and the next
page resumes from the row it kept, and it is the price of ordering a document missing the
sort field as `NULL` orders: first ascending, last descending. A path page narrowed by a
part whose documents stand in the answer's path order — an equality, a tag, a finding or a
path part either way, and a membership naming at most sixteen values or a presence
ascending — drives from the first such part's source: the part's index holds the path after
its key and value, so the page seeks the part's documents from the place it resumes at and
within every path part's range, sorts nothing, and costs the documents it reads, never the
ones the part matched before its place or past its last row; every other part tests each
document at its key. Those it reads include the ones another part then rejects, each read
once over a drain; which part drives is the first in the request's order, not the rarest.
A wider membership merges too many seeks to prepare for every page and drives no page from
its source. A page no part can drive that way — narrowed by a range, a full-text match, a
resolution or a links-to part, a wider membership, a membership or a presence descending,
or any part on a field sort's page — first asks its parts in the request's order whether
one keeps no more documents than the page reads, and the first that does drives the page
from its seek, walking nothing; otherwise the page walks its own order and asks its parts
what they keep in rounds, against a budget that doubles. A round walks at most the budget's
rows of the page's order past where the last round stopped — first reading the row a walk
that long ends at, then walking to it, every row at its path included, and testing every
part at each document's key — and where that leaves the page short, asks its parts again
whether one keeps at most the budget. **A window is counted in the page's own rows**, each
read by the seek that walks them, so its cost follows the rows the walk passes and never the
documents between them. A find's rows are documents: a path page, and a field sort's missing
section, which walks every document in path order passing the ones that carry the key, read
the window's end off `documents_path_nocase`, one document past an offset, narrowed by no
part; a field sort's valued section, one row per document, off its own statement narrowed by
no part. A validate's and a repair's rows are findings, and their window is read arm by arm:
each kind the walk reads — over the rule's own rows where a rule is selected — names the path
of its finding a budget past the walk's place by its kind's own page seek, narrowed by the
path parts alone and read one finding past an offset, with no merge and no join; the window
ends at the earliest of those paths in the answer's path order, an arm holding fewer than the
budget bounds nothing, and where none holds that many the walk reads to the end. The walk
reads every finding up to that path, every one at it included, from every arm, and the next
round resumes past the path. Each ask is one count per part of the
distinct documents among the rows of the part's index seek alone that stops one past its cap
— every condition the index does not answer dropped, so a document the seek reaches and the
part rejects counts too. The first part within it drives the rest of the page from its seek
and sorts what it matched; otherwise the budget doubles. The budget starts at eight
documents per row the page reads and stops at the ceiling, the greater of that and the
square root of those rows times the documents the vault may hold, read as its greatest
document row id once, the first time a round leaves the page short; a page no part within
the ceiling drives walks on unbounded. The budget is one number read in two units: a
window counts it in the page's rows, on each arm, and a count in documents. A row stands at
one document, so the budget's rows on an arm stand at no more than the budget's documents,
and a part keeping at most the budget drives the rest of the page from that many documents
and the rows they hold. A round costs its budget per arm — its window at most that many index rows on
each, each count at most one document past it, its walk fewer than that many rows on every
arm but the one its window ends on, and that one's up to the end path's findings — and the
budgets double, so a page costs about the last budget it reached, at most the ceiling, times
the arms it reads. A part spread through the vault leaves a page to walk its rows over the part's
share, and the rounds stop at the first budget past that walk, so the page costs the walk it
needs, at least eight documents per row, beside a first count of a document per row, and a
drain is linear in the vault: what a round's
window counts past the page's last row on each arm, counted again by the next page's, is at
most its budget — eight per row on a first round, otherwise twice what the page walked before
it — and the walk reads no row past the page's last, so each row is counted a bounded number
of times on its arm and walked once. A part
keeping at most the ceiling drives a page once the budget reaches what it keeps, so the page
costs about what the part keeps, and a drain its pages times that — at most the vault where
the vault's term sets the ceiling, eight documents per row it reads where the floor does. A
page whose part keeps no more documents than it reads is driven by its first count, reads no
window and no span, and costs what the part keeps; one whose part keeps a few more walks
eight documents per row, asks at that and drives from what the part matched, so it costs
about its rows whatever the vault — the price of walking before it asks: a page whose part
keeps more documents than the page reads but no more than about eight per row pays its
first window, up to about five times the steps it took when such a page asked at the
ceiling first, a constant that does not grow with the vault. Once the budget reaches the
ceiling, a page walking past many rows to the next of a few pays for the many, each once
over a drain, a declared limit: a part's documents bunched together, or a part whose
seek reaches many documents it rejects — findings at paths no document stands at, values
of the wrong declared shape or failing a folded key's typed order, links whose key names
another document, paths under a glob's literal prefix the glob rejects — which its count
takes for kept, so the page walks on — or a part keeping many documents of which few
hold the rows the page selects, among many rows at documents it rejects — a validate's
findings of one kind, severity or rule, or a field sort's section of documents carrying
its key — whose count is of documents and not of those rows, so the page walks on past
the ceiling though the drain stays linear: its rounds to the ceiling, windows counted in
its own rows and counts, come to a few times the rows the page passes, and each row past
them is walked once; no index holds such a part's documents in a page's order.
Content predicates match only readable documents, including absence and negation of
fields, tags or links: unknown content establishes neither a value nor its absence.
Path-only predicates still match a broken document's name. Inequality and absence seek
the documents a page must not hold, so a page they alone narrow seeks its order index
as a page with no filter does and tests each row against them at its key. Two bars hold this, one on the
work SQLite counted running the page: no page statement reads `documents` end to end or
steps through a full scan, no page without a filter builds a temporary B-tree or sorts, and
a page driven by a filter's seek for the rows it keeps reaches them by that seek's keys
handed it and sorts at most once per page statement; a path page a filter's source drives
seeks that filter's index from its place and sorts nothing; a part's count is the part's own
seek, costing the same however many documents the part keeps past the budget it is asked
at; a page's continuation narrowed by any part matching every document the vault adds, in
path order and in a field's, near the start of what the part matched and near the end,
costs the same while the documents the part matches grow with the vault; and a drain
narrowed by a part no page drives in its order — a range, a full-text match, a links-to
part, a membership of more than sixteen values, a presence descending and on a field's
page — or by a full-text match beside a path part, which bounds a validate's walk and its
windows and drives a find's path page from its source, matching a fixed share of the vault,
a find's, a validate's and a repair's alike, costs the same per matched document at two
vault sizes, a validate's and a repair's drain of a kind one document in a hundred holds,
under a part matching every document, costs past its first page what a drain of as many
findings one document in twenty-five holds costs, a first page narrowed by a part
matching three documents costs the same at both and walks nothing, and every such drain answers the matched
documents once in the answer's order whichever drive each page took. Each of these work
bars counts every statement a page's drive ran — the walk's windows, the parts' counts and
the vault's span beside the page statements. Each filter is one index seek, judged
on the rows its own subquery reads: equality, inequality and membership on `(key, raw)`, on
`(key, typed)` where the key carries a typed order, or on `(key, folded)` where it is a tag
key — the `tags` carrier, declared or not, or a key declared `tags` — whose value rows hold
the tag each names under the tag fold, `#` marker dropped, so its equality compares the tag a
value names as a rule's selector does, or a key declared `link`, whose value rows hold the
key the schema's link reading, which the host hands the store in the field declaration,
gives each link, its alias dropped, so its equality compares the link a
value is as a rule's selector does and a value that is no link is refused as an unreadable
bound; where the key declares a shape, a value counts only
where the key's presence row, one primary-key seek, names the container that shape holds, so
a list under a key declared single and one value under a key declared a list are no value,
as a value failing its declared type has no typed value; presence and absence on the presence
rows; a `before` or `after` bound on the order's value column; full text through the index's
own `MATCH` selection; a path glob on the range its literal prefix opens in the path index,
`documents_path` where the root tells spellings apart and the folded prefix's range of
`documents_path_nocase` where it folds ASCII case; a schema selector's `exclude.path`
on `ReadFilter::ExcludePathGlob`, an in-process excluding filter tested at each reached
document's row id that never drives a page and adds no wire predicate;
a resolution target on each normalized suffix range its class opens on every root; a tag by its folded name,
on the folded-name index; a finding by
kind under the active fingerprint; and a links-to part on the link index, below. The full-text match shape is barred as that filter, and
suffix/stem resolve and findings-for-path are read through statements the seam above bars;
findings-for-path is also a validate narrowed by a path part, below. Suffix/stem resolve to
one document is the get builder's too, below. A find's cursor names the order its page was
read in — the sort key and direction, and the path ascending where the sort key is outside
the field universe — and refuses in another.

**The count-by-field shape has a builder** beside it: the count builder compiles a
request's conjunction through the one compilation every read builder shares — so a part
narrows a count exactly as it narrows a find, and is reported the same way where it cannot be
applied, except that a `resolves` part is reported as not applicable and filters
nothing — and groups the matched documents into tallies. A key holding a set groups a
document once per element, a tag grouping once per tag under the tag fold, and several keys by their cross
product, so a tally counts documents and one document may stand in several groups; a
key the declaration gives a typed order groups by typed equality. Broken documents are
excluded from field and tag groupings, including every `null` member: unknown content
is never absent. Ungrouped and path-only counts include their names-only rows. A member
is `null` where a readable document carries no scalar value under its key — and, under a key with a typed
order, where no scalar it carries reads as that type. A grouping by a key with a dated
order is advised as a grouping where the key holds both offset spellings, since it decides
which dates are one tally. It names four
statements under the same discipline, each carrying a plan bar with a negative control
and held by a census to exactly one bar: the ungrouped total, the count of `documents`
or of the rows a filter's seek reaches by row id; the tallies whose leading member is
`null`, probing each document for a value under the leading key, driven by a keeping
part found at doubling caps so its cost follows the smallest part's seek, which may
count documents the part later rejects; the tallies whose leading member holds a value;
and the window read, one unfiltered value-index entry at the walk's budget. The valued section uses the
shared per-request drive: a part within the ceiling drives from its matched documents
when the budget reaches them; otherwise it walks the leading member's value index —
`(key, raw)`, `(key, typed)` or the tag's folded name — from the page's position, testing
parts per document, in windows ending at a whole leading group. Every trailing member is
reached by the document. A work bar reads
the same statements' SQLite counters over two vault sizes: a count narrowed to the same
documents costs the same at both and steps through no full scan, and an unfiltered
single-key count reads its `null` section once per drain;
a broad filtered single-key continuation costs the same as its matched set grows, and a
fixed broad match costs the same first page as unmatched documents grow the vault. A
second pair holds the documents and their groups fixed and grows their bodies from 64 bytes
to 16 KiB: every count costs the same over both, and none runs a page of document rows or a
hydration to count it. The counters count steps and not the bytes a step reads, so a payload
bar holds the bytes: over every grouping the work bar reads, under every part a count
applies, and at each continuation the plan bars resume, no statement a count runs — tally or
compilation probe — reads a document's body, its frontmatter or the full-text body column,
judged on the columns the plan handout reports each statement reads.

Multi-key counts stream one complete source aggregation into a private named SQLite
result relation under the store's derived data directory. Its normalized tuple primary key orders nulls, typed sort keys,
folded tags and raw UTF-8 bytes; complete labels and distinct-document counts remain the
source composer's responsibility. `norn-db` owns the disposable open and driver recording;
`norn-store` owns result SQL. The result has no migration, epoch or permanent projection.
Source handles remain read-only. Subsequent pages seek the result rather than sorting the
source suffix. Drain work is barred over constant, null, balanced and unique leading
members, with and without filters, including source aggregation and result insertion.
Result statements have a separate closed census: configuration, create, begin, insert,
commit, page, size and identity. Plans are captured on the connection that runs them;
bulk insertions keep one record with an execution count instead of growing the recorder
with the result. Snapshot counters count source work; `CountWork` and the host's statement
trace also count disposable-result work. Payload bars cover both connections.

Results are store-owned and shared by reader pools, including pools installed by schema
reload. The production defaults retain at most 32 results for ten minutes each.
Independent sealed read-only connections page the same immutable result concurrently;
no application lock spans result SQL. Each open result reader has a 64 KiB SQLite cache
and participates in the host-wide connection budget. Idle readers are reused across a
burst and can close without losing the result file. Disk follows the relation's bytes
unless operator per-result or total quotas are set; source sorter spill remains ordinary
query working storage outside those quotas. Registry reservations include populations
in flight and charge disk until the last reader of retired storage closes.

Identical selections against the same store epoch, write generation and schema pin
share an in-progress population. Followers keep their own complete source-and-scratch
grant and snapshot while waiting under their acquisition deadline. The leader never
waits for another connection. The short registry lock spans no SQL, open or close.
Pruning precedes retention admission, retires expired results' idle readers immediately,
and closes resources outside the registry lock. Active readers keep their storage and
quota charge until close. Result readers never busy-wait: an immutable result has no legitimate writer, so
external lock contention refuses transiently. A transient result failure keeps a healthy result retryable;
actual result damage retires only that result. No source snapshot or read demand
survives a request. Inspection publishes no result whose report is discarded.

`norn-db` exclusively creates named files with private directory and file modes and
checks identity when reopening or removing them. Normal last-reader release removes
storage. Host construction finishes its startup sweep before attaching stores. The
startup sweep covers only derived directories that no vault in the serving set owns; a
registered vault's results, and its maintainer lock, are left to its attach, so that lock
is never released just before the attach takes it again. Startup,
attach and rebuild sweeps hold the derived store's maintainer lock and remove only
recognized result names; another active maintainer's files are untouched. A newly
acquired maintainer may unlink files of a retired store instance even if old reads
still own them. Already-open handles finish; reopening a lost name expires the result.
Cleanup failures remain diagnostics and do not withdraw source trust. A crash can
leave files until a successful sweep. Sweeps open no source database and read no vault
file. There is no background result-expiry timer. Native process RSS and descriptor
pairs in `count_memory` cover working memory across result sizes and release at
observed expiry and teardown.

A retained count's rows, typed orders, reports and advisories stay fixed at `counted_at`.
The outer answer reading describes current trust and acquisition. A continuation of that
same result reports no movement; one newly admitting a tuple continuation reports ordinary
movement to its source. Expired or lost results require restart, including after idle
detach or store replacement. Busy and capacity refusals are retryable, and a quota established by admission
checks names the quota. SQLite reports allocated-page exhaustion and filesystem exhaustion
with the same code, so a storage-full refusal conservatively names both remedies.
Fresh first pages fall back to source paging on any retained-result failure, with a
tuple-only cursor; this includes inability to create scratch storage. Continuations
report the scratch failure with guidance to restore temporary storage or process resources
and retry. Changed selections are detected by their digest before result lookup
and follow normal tuple-position checks even after expiry. Reuse never renews the absolute
deadline and requires at least half the configured lifetime to remain. ADR 0042 records
the retained-continuation exception to source freshness and restates the reader contract.

**The findings-for-path shape has a builder** too: the validate builder reads the findings
standing under the active fingerprint — every finding recorded under the schema the
snapshot pins — and runs no rule and emits no plan. It answers a page of finding rows in
`(kind, path, position, id)` order, one kind after another, with paths in `(path COLLATE NOCASE, path)`
order on every root — the order a find answers paths in — and a path's findings by their
position, the ordinal of the link each is about with a finding about the document ahead of
every link's; or a summary of one tally per kind and severity, which is one aggregate and is
not paged. Both shapes report whether any error matches the filters, kinds, severity
floor and rule. Every page and summary for the same selection and snapshot shares this
verdict. The store runs one existence statement on that snapshot unless the filters
already exclude every finding or the store can reuse an identical verdict as described
below. An unsatisfied part is reported alongside the verdict.
The position is a generated column, the ordinal with `NULL` read as `-1`, because a
row-value seek that reaches a `NULL` passes no row. A link holds at most one finding under one
fingerprint, a partial unique index refusing a second, so only findings about the document
share a position at one path. Its conjunction is compiled by the same
compilation, with a `resolves` part reported as not applicable and a mixed-offset comparison
advised as a find's is, and one rule decides what a
part judges: a path part judges the path a finding stands at, so a finding where no document
row stands is found by the path naming it, and every other part judges the document row at
that path, which a finding with no row beside it never satisfies. A finding row carries the
candidate head and total the pillar stores, and an ambiguous link's finding a hint naming the
`find` that enumerates its class, read through the one accessor a find's findings column reads through, so a finding
is the same row on either verb. A finding judged against the schema rules also carries the
identity of the rule set it cites and the bounded head of the value it judged, and every
response carrying finding rows — a validate page, a get's record and page of findings, a
find's and a search's page — carries each rule set its rows cite exactly once, beside them,
as the names of its rules, resolved by the one statement every such response shares, so
a row's bytes grow with neither. A set's identity resolves only against the sets of the
response carrying it: it is where the store filed the set, stable across neither responses
nor schema pins. Rule judgment in derivation files every finding that cites a rule or
names a value. **A validate may select the findings citing one rule**: the rule
composes with the kinds, a severity floor, a path part, a document part and paging, a
summary tallies only the findings citing it, and a rule the pinned declaration does not
declare is refused as `vault/unknown-rule` naming it rather than answered with an empty page.
It names eight statements under the same discipline, each
carrying a plan bar with a negative control and held by a census to exactly one bar: a
kind's page, a seek of `(fingerprint, kind)` in `(path COLLATE NOCASE, path, position, id)` order past
the page's position on all four — of `(fingerprint, kind, severity)` where a severity floor admits one
severity — over the indexes that hold the path under `NOCASE` with a bytewise tie-break, that
a path part's folded range bounds on every root, and that a document part keeping its
documents in the answer's path order drives instead from its source — the part's documents
sought from the page's place and each one's findings at its path, so a continuation costs
the documents it reads from its place to its last finding however many the part matched,
those holding no finding the page selects included, each read once per kind a drain pages — while
where no such part narrows it, the section walks and asks as a find's page does (its budget
counted per finding row the page reads, its window in the kind's own findings), a part within
the budget drives it from the documents it matched, and otherwise the section seeks its kind
and tests each document; and the summary, a covering seek of
`(fingerprint, kind, severity)` per
cell it admits grouped in the index's order, or, where a document part keeping what it seeks
drives it, one covering seek per matched document and cell, its groups sorted; a rule's
page and a rule's summary, the same two seeks one column further in — `(fingerprint, rule,
kind[, severity])` over the finding-to-rule rows, which hold one row per finding and rule it
cites with the finding's key copied beside the rule in the findings' order — each rule row
of a page reaching its finding by row id and a rule's summary reading neither; the rule
sets a page cites, one primary-key seek per set; the verdict, one `EXISTS` over the
summary's cells narrowed to the error severity; and the two reads of a repair batch,
described below. A work bar
reads their SQLite counters over two vault sizes: a validate narrowed by kind, severity, a
fixed path range or a selective document part costs the same at both and steps through no full scan, on
either root, and so does one selecting a rule together with any of those; a page of a range
that matches every finding costs the same at both, by kind and by rule alike, and a page
deep among many findings at one path costs what the page one page in costs; a continuation
narrowed by any document part matching every document the vault adds, near the start of
what it matched and near the end, costs the same while the documents it matches grow with
the vault. The bar counts every statement the page's drive and the verdict run. On a
root that tells spellings apart a path part's folded range also reads the findings at paths
spelling its prefix in another case, which its glob rejects. A
payload bar holds that no statement a page or a summary runs, under every narrowing the drain
reads, reads a document's body, its frontmatter or the full-text body column.

The verdict covers the complete selection. It seeks each error cell through the covering
`(fingerprint, kind, severity)` index, or `(fingerprint, rule, kind, severity)` for a rule,
within any path part's folded range. A document predicate tests the document at the
finding's exact path. When a document predicate can drive from its index, the verdict
tests up to sixteen error candidates first. If none matches and the error cells hold
more, the same statement switches to the matched documents. For a single kind it
seeks that kind's error cell at each document's path. For multiple kinds it seeks
`findings_path` once per document and checks kind and severity there. A rule filter
then tests membership by the `(finding, rule)` primary key. The verdict stops at the
first qualifying error. The work bar grows excluded errors with selective field and
full-text predicates and grows matched documents where errors are scarce.

A finished store retains its sixteen most recently used verdicts for selections with a
path or document predicate. A glob without a literal prefix can test every error on
the first page. Reuse avoids repeating that work on each continuation.
The store's reader handles can reuse a verdict for the same full selection,
epoch, write generation and schema pin. Page size and cursor position are independent
of that selection. Snapshots established during construction compute their own verdicts
because construction can publish indexed facts without taking a generation. After the
store commits construction, a new snapshot can reuse a verdict even while the host
still reports warming. Snapshots with relations still loading always compute their own.
Standalone findings deletions on a finished store take a generation in their
transaction when they file no replacements.
No lock spans verdict SQL, and the counters record only statements
that ran. The drain work bar grows both the matched warnings and the excluded errors
while checking that later pages do no further verdict work.

**The same builder reads a repair batch path-first.** Where a validate pages kind-first, a
repair plans a document at a time, so the builder also answers the findings of the next
documents in `(path COLLATE NOCASE, path, position, id)` order across every kind read,
resuming strictly after a document path rather than after a finding. The selection is a
validate's — one compilation, the same refusals, a rule composing with every other part —
and the batch is one merged read: a compound statement with one arm per kind, each arm the
seek a kind's page is (over the rule's own rows where a rule is selected), joined by `UNION
ALL` and ordered together, which SQLite runs as a merge of the arms' own orders with no sort
and no index added for it. Where a document part keeping its documents in the answer's path order
narrows the batch, the read is one arm instead: the part's documents from the batch's place,
read once, each seeking every kind read at its path, so only one document's findings are
ordered among themselves; where no such part narrows it, the read walks and asks as a find's
page does, its window the earliest of its arms' own, a part within the budget driving each arm from
the documents it matched, which the arm sorts, and otherwise each arm seeks its kind and
tests each document. A batch holds about
its limit in findings and never splits a document's selected findings: where the limit falls
inside a document, a second statement reads that document's remaining findings, pinning its
path by the folded and the bytewise equality together so that it still seeks and testing the
document at its key against every document part, and a third
probe of one finding tells whether documents remain, by the drive the first read settled
on, or, where that read filled within a round of its walk, by a walk on from that round: to
the end of its window where that lies past the cut document, then in rounds from the first
budget again, asking no count the first read answered. Two paths that differ only in case are
two documents, compared bytewise. The cursor a batch mints names the last document it
covered, under no fingerprint, only where more remain, and is its own row type, so a
validate's cursor does not continue a repair nor a repair's a validate. Both reads carry a
plan bar with a negative control, and a work bar over two vault sizes holds that a batch no
document part drives costs the findings it reads and steps through no full scan or sort, and
that a continuation narrowed by any document part matching every document the vault adds
costs the same while the documents the part matches grow. A
first batch also counts the selection (see Mutation, `repair`), so its cost follows the findings the selection
admits; the counter lane holds a repair narrowed to a path flat across vault sizes. The
host's `repair` verb pages through it, one batch per request.

**The field universe has a builder** as well: the describe builder answers the vault's content
model, declared and observed, as a page of facets in `(kind, key)` order — the kinds in the
byte order of their codes, as a validate reads its finding kinds, each kind's facets in the
byte order of the text that keys them — narrowed to the kinds a request names. It answers keys and declarations
only. The declared facets — each declared field with its type and the shape it declares,
the declared tags, the tag patterns, the path rules, the stance on an undeclared tag, each
creation rule and the inbox with every template reported as its source text, and each schema
rule as the schema writes it, every part it declares spelled as written — save a
selector's values, each reported in the spelling the selector compares it by, a field row's
spelling of the scalar, so `1.50` reads `1.5` — and every part it does not left out — are
read off the declaration the host hands the store,
which carries the pinned schema's declared fields with their types and shapes, its tag facet, its path
rules, its creation rules and inbox and its schema rules, and is refused unless it names the
schema the snapshot pins; they are a read of memory, drawn from the page's position, and run
no statement. The observed fields are the keys documents carry, one facet per key listing
every container some document holds it in. The order is no schema's, so a cursor is judged
positionally and names no fingerprint. It names one statement under the same discipline,
carrying a plan bar with a negative control and held by a census to exactly one bar: the
observed-field page, the key walk a find's field universe also reads through — one seek of
the presence index for the least key past the page's position, then past each key it
reached, bounded by the page — with one covering seek of the presence index's `(key,
container)` per container at each key, so it reads the index and never a field row. A work
bar reads its SQLite counters over two vaults: a page costs the same over 54 documents of
64-byte bodies as over 1004 of 16 KiB bodies carrying 200 more distinct keys, steps through
no full scan and sorts nothing, so its cost is linear in the keys it pages; a payload bar
holds that no statement a page runs reads a document's body, its frontmatter or the full-text
body column, which the counters cannot see.

**The full-text match shape has a builder** of its own beside that filter: the search
builder answers the lexical floor of `search` — BM25 over the full-text pillar, so it is
transactional with derivation and runs no model. It reads a lexical request of its own,
never the wire's `search` params: that request names no rung set, and its floor, its bound
and its cursor are the lexical rung's own, so the host builds it explicitly; the rungs
above the floor are an engine's, and fusing them, with the fused answer's floor, bound and
cursor, is the host's. So is a requested explanation: where a search sets `explain`, the
host explains each returned hit from the ranking it ran on the same snapshot — one rung's
scoring method and native score, or each fused rung's one-based rank and reciprocal-rank
share, summing to the score — and changes no hit, score, order or cursor; the store's
lexical page carries none. A query is plain text: it is
split into terms at whitespace, every character Unicode reads as whitespace, and at NUL.
A term holding no word, as the index's tokenizer reads words, is dropped; each other term
is quoted so that no character of it is match syntax, and a hit is a document holding
every such term, a term holding several words matching them adjacent and in order.
Matching folds case and diacritics as the tokenizer does (`remove_diacritics 2`), and
FTS5 compares a word by its first 32768 bytes, in the index and in a query alike, so two
words sharing those bytes match each other through a search's query and a `matches` part
alike. The word rule is one function over a table of the code points the tokenizer
begins a word at — the bundled FTS5's Unicode tables, which class letters, numbers,
private use and every code point they hold no category for as word characters, so an
emoji newer than those tables (`🙂`) is a word where an older one (`😀`) is not — and a
contract test reads that table back from the store's own full-text index for every code
point. A query holding no word answers no hit, runs no lexical page, and is reported. A
hit's score is FTS5's BM25 negated, so it is higher for the more relevant hit, and hits are ordered by score descending, then by path in byte order; a
floor admits the hits scored at or above it. A page resumes after the `(score, path)` its
cursor carries, compared with each match's score as the page computes it, so a drain on
one snapshot is the whole ranking. Its conjunction is compiled by the same compilation,
with a `resolves` part reported as not applicable and, where a lexical page runs, a
mixed-offset comparison advised as a find's is, and a hit's document row is hydrated
through the hydration a find's rows are read through, only where the request names a
column. It names three statements under the same discipline, each carrying a plan bar with
negative controls and held by a census to exactly one bar. The lexical page's searching row is the read of `documents_fts` through its `MATCH` selection — the bundled
FTS5 plans a read as `SCAN <table> VIRTUAL TABLE INDEX <idxNum>:<idxStr>`, a spelling a
SQLite upgrade may change, and the bar holds `idxStr`
to a `MATCH` and `idxNum` to zero, so the module hands back no order of its own — as the
outer loop, each match reaching its document by row id, and one temporary B-tree for the
page's order. Each filter tests a match before it is scored. **Ranking costs the matched
set**: every match the filters keep is scored and sorted before the page's first hit is
known, a continuation included. The held paths — which of a set of paths the snapshot
holds as documents — are barred to reach each document by one seek of `documents_path`,
the path list the outer loop and no document read end to end, so the question costs the
paths it is handed and never the vault. The feed rows — how many rows each change feed
holds past a generation, counted to a bound — are barred to read a range of
`documents_change_feed` and a range of `tombstones_change_feed` past the generation, with
nothing read end to end or sorted; the statement itself stops each range at the bound, so
the count costs at most twice the bound whatever the feeds hold. A work bar reads the page's SQLite counters: beside 50
documents of 64-byte bodies and beside 500 of 16 KiB bodies that the query does not
match, every search costs the same; beside 50 and 500 that it does, a page's work grows
with the matches, and a narrowing part narrows what is scored but not what is matched. A
payload bar holds that no statement a search runs reads a document's body, its frontmatter
or the full-text body column: a `MATCH` and `bm25()` read the index through the column
FTS5 names after its table, never the text the index is over. A full-text match is read
through a find's `matches` part or a search's query, and through no other read.
Loading the index, FTS5 reads its own configuration end to end, every row of
`documents_fts_config`: the store sets no option there, so the table holds the module's
version row alone, and the read costs that one row whatever the vault holds.

**The suffix/stem resolve shape has a builder that answers one document**: the get builder
resolves a target through the one resolver — the class a find's `resolves` part reads, under
the snapshot's path order, less the places the schema ignores, the anchor split off first —
and answers exactly one document or refuses: several with the head of the class in the
resolution ladder's order, at most five, each named by its minimal disambiguating suffix,
with the total and the hint naming the `find` that resolves them all; none as an unknown
target. It answers the document's record through the hydration a find's rows are read
through, the section a heading anchor names, the block a block anchor names, or one page of
one nested collection. A collection's cursor names the collection it pages, and refuses on
another. A page of links resolves each link it holds as a find's links column does, below. A section runs to the start of the line holding the heading that ends it,
so a container's prefix on that line is the next section's. The store parses no document, so a section and a block are read
through the reader the caller hands a get — `norn-text`'s one section resolver and its one
block reading — over the one document's heading rows and body. An empty anchor, `note#` or
`note#^`, names no place and answers the record. Any other heading anchor is read as written —
a target's and a wikilink's are literal, and a Markdown link's fragment was percent-decoded
once where the link was parsed — and matched by three readings, each tried only where the one before matched no heading,
and a read and a write match through the same three: the anchor's text with ASCII case and
ASCII whitespace folded, against each heading's text folded the same way; the heading text
past the anchor's `#` markers — an ATX-shaped anchor's (`## X` names the heading `X`), or a
heading chain's last heading (`Top#X` names `X`) — folded the same way; and the anchor against
the heading's slug, exactly. Headings the fold makes one are one anchor's matches, so a write
of `dup` over `## Dup` and `## dup` refuses as ambiguous where a read takes the first. A get
matches an anchor over the document's headings in memory, a pass bounded by the one document;
a get's work counts the heading rows the match was handed, at most that document's headings.
A section or a block the document does not carry is answered in band beside the record of its
path alone. A Section or Block Get of a broken document instead answers
unknown(unreadable): its absent body proves neither that the anchor exists nor that it is
missing. Standalone links, headings, blocks and tags pages carry the same unknown state
through `Content<Page<T>>`; a findings page still projects normally.
It resolves its target through the find builder's class statements, the reads every
resolution of a target runs, and names five statements of its own under the same
discipline, each carrying a plan bar with a negative control and held by a census: the
document's headings and its block definition, seeks of their
`(document, ordinal)` indexes at the document; its body, by row id; a collection's page, a
seek of its `(document, ordinal)` index from the cursor's ordinal; and the findings' page, a
seek of `findings_path` at the document's path and the active fingerprint past the cursor's
position, kind and id, in the `(position, kind, id)` order a find's findings column reads a
document's findings in, under a cursor key of its own, since a validate's finding cursor is a
place in the validate's kind-first order. A record's findings column and a findings page each
carry the rule sets their rows cite, read by the one statement every response carrying finding rows shares. Resolving a target costs its class: the head sorts every document the class's ranges
reach, so the class grows with the vault only where the vault adds documents the target
names. A work bar reads the SQLite counters of every statement a get ran over two vault
sizes whose classes did not grow: every shape costs the same at both, an ambiguous target's
refusal among them.

**Links are resolved at the read, and the links-to shape has a builder.** A link row stores
the link as written; what it names is read at the instant of the read. Which reading a
target takes is the wire's one addressing selector
([ADR 0040](decisions/0040-a-link-resolves-as-obsidian-resolves-it.md)): a link written
with a protocol other than `vault`, or a Markdown target opening with a URI scheme such as
`mailto:`, is addressed elsewhere, names no document and is not judged. The family takes
the target text: a wikilink's is read as written, nothing decoded, so `[[space%20name]]`
names `space%20name.md`; a Markdown destination has its query cut off and is split into
segments, each then percent-decoded — so an encoded separator is a character inside a
segment and names no document, and a segment that decodes to `.` or `..` is data. The form
then chooses where the target is read from, alike in both families. A target whose first
segment is `.` or `..` is a path from its document's folder, one opening with `/` a path
from the vault root, and a `vault://` target a rooted name read from the vault root the
same way, never as a suffix: `.` and `..` fold, a path climbing above the root names
nothing, and the path names the document at it with `.md` appended, plus the path
itself where its leaf carries an extension: a `.md` document or a vault file, both compared under the shared key. Any other
target, a Markdown destination such as `dir/t.md` or `t` among them, is a suffix address,
resolved through the one resolver under the store's comparison key and the schema's
ignored places, whatever its leaf carries: its exact vault path first, and only where no
admitted candidate stands there, every path it is a segment-aligned suffix of. No other
extension than `.md` is removed. A
same-document anchor names its own document. A link is
judged by resolving it first: one document or vault file is healthy, more are ambiguous,
and zero candidates is broken, except that an absent path target beneath an unreadable-directory mark is not judged. Suffix addresses stay judged over held names. Anchors on a vault file or a broken document are not judged.
A broken document has `body IS NULL`, so its headings and blocks are unknown. An empty readable document holds a
content hash and body `''`, so its missing anchors are still judged. The anchor predicate
costs one primary-key seek per judged link and target pair. A healthy link written through
`vault://` also files a `link/vault-scheme` warning, since Obsidian has no such scheme and cannot open it; the link
keeps its place in the link graph, its backlinks and the cascades, and a `vault://` link
whose target lacks its anchor files the missing anchor alone, as the store holds one finding
per link. A
heading or block anchor is carried as written and not checked on the row. So a row's links
column and a get's links page carry, for each link, the head of the documents and vault files it names now —
at most five, in the ladder's order, each by its minimal disambiguating suffix, with the
total — and the health that gives it. The column is read only where it is named and is cut
at the per-row ceiling with its true total beside it. **A page's links are read as one
set**, from the keys derivation held each link under rather than by re-deriving its address:
one statement reads what every link on the page names, each distinct key once, and one more
names every candidate, so the column and a get's links page cost a fixed number of
statements however many links and rows they carry. A work bar holds that a row of two links
and one of forty, a page of one row and one of eight, and a links page of one link and of
forty run the same statements, and that a row's column costs the same work beside 40 and
beside 400 more documents.

**The link index is what a links-to part seeks.** Each link that can name a document is held
in `link_keys` under the keys a seek finds it by, derived at the write from the link and the
path of the document holding it: an unprefixed target's, in either family, under each
prefix its suffix probe opens — one, or two for a leaf carrying the optional `.md` — beside
the segments its target spells, its exact vault paths being the documents whose whole suffix
key equals one of those prefixes; and a `./`, `../`, `/` or `vault://` target's under each
vault path it names, one or two by the optional `.md`; each under the comparison key. A link
addressed elsewhere, or naming no vault path, is held under no key. A
`links_to <target>` part first resolves its own target to one document; a target naming
several documents or none is reported in band, beside the head of an ambiguous one, and
matches nothing. It then matches the documents holding a link whose resolution is exactly
that document: a link naming two or more documents is a backlink of none of them, and a
broken link of none. Backlinks are this part on a find; it composes into the one conjunction
a find, a count and a validate share, where a validate judges the finding's document. The
filter is one of the find builder's fourteen, barred with them: the links that could name
the document are equality seeks of `link_keys_key` at each segment-aligned prefix of the document's suffix key and at its
path, and each link reached is confirmed to name it alone by a seek of its own keys on
`link_keys_link` and of the documents each reaches — a range of the suffix key the root
probes, less the ignored places, or a seek of the path — so the part never reads `links` and
never scans the index. A path key is confirmed as a suffix key is, since a rooted name
reached at the document's path may name another document at its other optional `.md` path. A
work bar holds a links-to part to the same work beside 40 and beside 400 more documents,
and growing with the target's backlinks; a payload bar holds that
no statement a link's resolution or a links-to part runs reads a document's body or its
frontmatter.

The warm-zero counter bar gates full nightly/manual regression, and the find shape carries
four bars of its own. In the counter lane, a find through a live read hold reads nothing through `norn-fs` on its own
thread and lands nothing in the host's account of its jobs, at a pinned number of statements
a page; and an unfiltered find, paged newest first, counts the same work at 300 documents as
at 2000. Count-by-field, suffix / stem resolve, links-to, findings-for-path and full-text
match carry the same two counter bars, and so do a get's page of a document's links and a
describe page, each asked through its host verb in the bounded form its contract makes flat
and at a pinned number of statements. A shape's work counts the virtual-machine and
full-scan steps of every statement run on its snapshot, and holds them equal across the
pair. These statement counters do not see work a virtual table does inside a statement, so a
full-text match's posting-list walk is not among them; a search's page cost is read off the
matches the module hands back instead. Each pair has a control that grows with the vault and
reads more at the larger scale. The counter lane bars writes through the host as well: an
apply reads each file it touches the per-target read budget for what its plan does to that
file and no other file, commits one changeset, and mints at most one reader; a `set --where`'s
selector costs the same at 300 documents as at 2000; and a mass delete through the host holds
the Layer 3 per-key limit the store's own bar holds. In the memory lane, four `read-` bars
hold a process that attached a bounded memory profile and ran the read mix through the host's
read verbs: a find under a predicate, sorted and paged; a count by field; a get with suffix
resolve; links-to and backlinks; a validate narrowed by a path part, which is
findings-for-path; lexical search; and describe. Three bars hold whole-process peaks: a real
serving process at both profiles to a ceiling on its peak above a null server's and, at the
~2k-document profile, to a ratio over the peak of the same attach without the reads, and a
`norn-host` test child at the
~2k-document profile to a byte bar over its peak at the 300-document profile. The kernel
reports one peak per process, so they hold the highest peak any shape reached rather than
each shape's own. The fourth reads the most the shapes raised the live heap above the attached host,
counted by the process's own allocator, at the 300-document and ~2k-document profiles, and
bounds in bytes how far the second reading may exceed the first: a shape that keeps an
eight-byte id for every document while the find's pages are held fails it, even where the
whole-process peak absorbs whole rows. The reading is a high-water, so a retention that
stays under the find's pages is not seen. No query shape carries a timing bar. Three `plan-`
bars hold one planning workload that previews a repair, a `set --where`, a hub move with its
cascade and a delete, applies the last three as previewed and then applies the repair,
because a plan's memory is its operations and a fixed record per target, never the vault.
The heap the set, move and delete raise with their applies is bounded in bytes across the
two profiles, as is the heap the repair's apply raises, more coarsely than the read bar, because
an apply's publications reach the watcher's threads while it commits and move that reading by
about 31 KB: it fails a retention from about 24 bytes a document, or about 43 where that
excursion lands on the 300-document profile alone. A real serving process running the same
workload carries a ceiling on its peak above a null server's. Both heap readings are high-waters: memory planning builds and frees
under its own peak, about 171 KB at these profiles, is not seen, and work proportional to the
vault while planning is the counter lane's to refuse, which holds a `set --where`'s steps flat
across the two scales. NORN-131 watches the high-water limit, as it does the read bar's.

**A plan never holds the bytes of a file it did not author**, and four size bars hold that in
a second process of their own. Each compares a 4 MiB document's stretch with a 4 KiB one's in
the same process, each under its own mark, so it needs nothing from the planning process; it
is a separate process because the 4 MiB documents' freed allocations stay resident at the
allocator's discretion, so a resident-set reading of a process that held them would measure
the allocator rather than the plans. **A move that changes no bytes holds no copy of its
document once the vault has indexed it**: the heap the 4 MiB move's preview raises above its
mark may exceed the 4 KiB move's by no more than one 64 KiB chunk of the streamed hash, and a
preview that reads the moved document whole fails it by about four bodies. **Its apply holds
no more than the commit's derivation of the document it lands**: the commit re-reads and
derives that document through the one derivation every heal runs, and that cost is the
derivation's, not the plan's. So the process also renames each document into the vault from
outside it and reads what the live host's own derivation of it raises the heap by, and the
4 MiB move's apply may exceed the 4 KiB one's by no more than that derivation pair's difference
and the same 64 KiB; an apply that keeps a copy of the landed document across its commit fails
it by about one body. That bar sees only what the apply holds above the commit's own
high-water, so an apply that reads the moved document whole while staging and frees it before
the commit passes it: the applier's guarantee that it holds no copy of a carried document is
carried by its seam tests in `applier/tests/carried.rs`, whose counting view asserts the
applier reads such a document whole zero times and observes it streamed, and the write
kernel's streamed copy (`Content::CopyOf`) holds one chunk by the construction of its one
streaming loop, which no test bounds by heap. **The derivation pair is barred at its own
measured floor**, four bodies and 64 KiB — the bytes read whole and pulldown-cmark's
first-pass tree over them, about three bodies — so the apply bar's yardstick cannot grow
unseen. **Watcher echoes are a timing hazard these bars avoid rather than read**: the host
handles an apply's publication and a write from outside on its own threads after the request
answers, and the echo of a large landed document costs about its body, so every size mark is
set once the live heap has stopped moving and every preview runs before the first apply. A
move over a vault whose index does not vouch for the moved document reads it whole once, a
declared limit not barred. **A move that rewrites the moved document's own links is barred at
its measured floor, not at one copy**: its 4 MiB preview may exceed its 4 KiB one by five
bodies and 64 KiB, the three allocations live together while the rewrite verifies itself — the
held before-body, the rewritten bytes, and pulldown-cmark's first-pass tree over them, about
three bodies of the fixture's plain prose lines. The verification re-scans the rewritten
document whole, because a backtick, HTML, a reference definition or the frontmatter reaches
content far from an edit, and pulldown-cmark materialises that tree before it yields an event.
Both floors are regression bars, not targets, and both are this fixture's: the parser's tree
grows with how densely a document packs Markdown nodes, so short-line or list-heavy documents
hold more than these five and four bodies.

### 4. One obvious path

**A second spelling of an existing operation is a defect even when its output is correct.**
This is the strongest of them, because it rejects working code.

It binds concretely: one plan vocabulary and one applier; one document parser; one render
seam; one resolution grammar across every target surface; one invocation path to the host;
one owner for machine-local state. Where a new capability looks like an existing one, the
resolution is sharply bounded jobs — not two overlapping surfaces that each mostly work.

No mechanical check carries this. Whether a change is a second spelling is a judgment made
in review, and it stays that way until a rule can express it.

### 5. The trust model

**The vault filesystem is a shared surface.** People arrive through editors and sync tools,
never through norn's own surface, so every change norn learns about late is a stretch of time
in which the derived database answers from a stale world. High-fidelity change detection is
therefore what buys the right to read SQLite and answer. Canonical warm requests perform
no filesystem check. An early read of a store under construction additionally checks its
build's root identity outside entry and watcher locks, as [ADR
0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md) permits. The heal ladder is why imperfect detection cannot corrupt derived state;
detection fidelity is why that state is worth reading at all.

Two mechanisms carry trust, and both are contract:

- **The proactive watcher** — immediate detection, over a fidelity ladder across
  filesystems: native notification where the platform provides it. Warm trust is contracted
  for local filesystems today; backend selection at registration is the carved extension
  point for coarser detection elsewhere. Its contract is directional — **over-report freely,
  under-report never.** A redundant re-derivation costs work; a missed change costs a wrong
  answer, so every tuning choice biases toward the safe direction, and a lost-notification or
  overflow signal marks the entry untrusted for a rung-2 re-heal rather than being absorbed.
  One accepted limit is the exception to that bias: the poll backend, which a registration
  selects explicitly, detects a change by stat alone — size, modification time, change time
  and inode — and reads content only where one of them moved, so an edit that leaves all four
  unchanged goes unreported by polling. The rolling heal below closes that gap.
  **The watch covers what the walk reads.** Neither backend follows a link inside the vault,
  so a dangling link costs nothing and a tree a link points at outside the vault is not
  covered; a file a poll lists and then cannot stat is a removal, not a failed backend.
  **Reporting less and reporting nothing are two states, and they resume differently.** A
  watcher still covering the vault that dropped or overflowed notifications re-heals on the
  host's own dispatch; coverage that *ended* — a failed backend, a vault root that left the
  watch — is terminal, and the entry stays untrusted until a client demands it back. The two
  carry different `norn-wire` reasons, because a state that recovers by itself and a state
  that waits are not one fact. **Damaged derived state carries the same principle twice**:
  the environment refusing and the store being damaged resume differently — one waits for a
  machine to be fixed, the other discards the derived state and builds it from the vault —
  so they are not one word; and damage itself splits by who resumes, because an entry
  holding the damaged database rebuilds it on the entry's own dispatch while an entry that
  met the damage establishing itself holds nothing to discard and waits for a client to
  demand one. Those are two `norn-wire` reasons, not one reason plus a read of what the
  entry is holding: holdings cross no seam, so a distinction a client branches on is a tag
  it can read or it is nothing.

  Watcher registration alone does not establish trust. A subscription first reports control
  state as `Synchronizing`, then `Live` only after its backend proves coverage over every
  registered edge; a synchronization failure is `Terminal(error)`. Attach and recovery wait
  for that boundary, run the hash-authoritative heal, reconcile the filesystem batches that
  accumulated during it, and only then publish `Ready`. Synchronization markers are not
  filesystem facts and never widen a batch to a vault rescan. The barrier does not mutate the
  vault, and a backend that cannot provide it refuses rather than silently changing the
  registration to polling. [ADR
  0017](decisions/0017-watcher-synchronization-gates-readiness.md) records the protocol and its
  trade-offs.
- **The rolling heal (formerly drift scans)** — every attached vault re-verifies its
  files in bounded maintenance slices, on either watcher backend. A pass is due one hour
  after attachment, then on the same hourly cadence. Each maintenance leg runs at most one
  slice, and legs run back to back until the pass finishes: the background scheduler starts
  the first at the pass's deadline, and each leg that ends with the pass still due schedules
  the next. No watcher poll starts one. A maintenance leg is also bounded by the background
  turn budget: its units run for at most that budget plus one unit, and it holds the claim
  beyond that only to drain the watcher batches observed meanwhile. An overdue pass
  waits while the entry owes a heal rung, an apply is queued, a reload waits, or watcher
  facts remain pending. Read traffic does not make an attached vault busy for this purpose. Watcher
  batches drain between slices. Shadow cleanup and store verification retain their existing
  fairness under sustained watcher traffic: a reconcile leg that ends with maintenance due
  hands the claim on to it ahead of another reconcile turn, and store verification runs on
  the background lane, which no reconcile holds back.

  Preparation retains one directory stream per depth and visits at most **64 enumeration
  acts per slice**, including directory ends and dot entries. Names are ordered in
  SQLite's disk-backed temporary database, with a **256 KiB page cache**, outside the
  lane-1 schema. The inventory resumes by key without listing earlier siblings or
  subtrees again. The attachment retains its proven filesystem root, so resumption does
  not repeat case-behavior detection. Temporary inventory and findings accounts vanish
  when their writer connection closes and are retired in bounded pages after a pass.

  The **one heal merge** reads successive path windows, checking at most **64 entries**
  and hashing up to **1 MiB of content per slice**. A file larger than that budget is
  read whole. Traversal stat can defer a file to the next slice, but only the bytes read
  and hashed decide whether it changed. A file growing between stat and read can overrun
  that slice's byte allowance. Its complete read still counts. These are working-set
  bounds, not a time guarantee for one file or its derivation.

  An inventory can span watcher turns, so each inventoried name is re-observed before
  derivation. A stored-only name is confirmed before pruning, preserving a document a
  watcher turn has added since enumeration. Changed listed spellings are replaced even
  when their bytes match. A respelling's retirement and derivation share one changeset.
  The merge also restores schema-stale rows and missing document findings. Findings accounting survives windows on disk. A bounded
  finishing pass re-files refused spellings after rows have vacated their rendered
  places, then prunes unaccounted findings by subject. Watcher turns withhold their own
  roots from that older enumeration's prune. A full recovery supersedes an unfinished
  inventory and retains its newly covered root for the next scheduled pass.

  Refused spellings that share one rendered place have a narrower convergence limit:
  a scoped watcher turn can leave missing or stale sibling findings, and a turn during
  the pass can also duplicate or omit those findings. The next complete pass
  over the settled names restores their census. Stored documents remain correct across
  this window; same-pass completeness of these collided-spelling findings is not guaranteed.

  `VaultStatus.rolling_heal` reports current pass progress, last completion, next due,
  and cumulative **watcher misses**, reset on attachment. Changed and created files count
  only when their descriptor-time mtime is at least **five seconds** old. Recent writes
  heal without counting. Deleted known documents count without that delivery grace.
  A file known by its content quarantine participates in the same classification.
  Content quarantines retain literal finding-subject identities, so a case-only
  respelling can count as a create plus a delete while its finding takes the listed spelling.
  Schema-only repairs and restored findings are not watcher misses. A successful slice
  changes neither trust nor the refusal vocabulary.

Their pairing makes fidelity observable: watcher misses are reported in vault status.
The serving soak does not capture the comparison telemetry; that capture remains
deferred. The rolling heal does not depend on the soak lane.

**Hash authority.** Only a content hash concludes "unchanged" **about a document** — anywhere
in the system. A stat fingerprint may prioritize work or raise suspicion; it may never
conclude. The asymmetry is why: a false "unchanged" destroys work or backs a wrong answer,
while a false "changed" costs a re-derivation. Reading and hashing a file is **one atomic act
against one file descriptor**, so the bytes hashed are provably the bytes read. Progressive
verification changes *when* a hash happens, never *what* concludes.

The store stamps a second class of hash beside the content hash — a sub-fingerprint per
derived part of a document, the body and the frontmatter projection — and it concludes
about that part alone. It is triage for a lane-2 consumer deciding whether the part it
derives from moved, and it is never fidelity: what says a document is unchanged is its
content hash, and no count of agreeing sub-fingerprints substitutes for one.

Fidelity telemetry and hash authority sit in different lanes. Detection-to-convergence is
the [churn suite](#2-the-heal-ladder)'s bar — convergence-to-equivalence with a
from-scratch build, which a watcher that under-reports fails — and that bar binds today:
the suite runs the warm path per pull request, and a report a watcher never made is a
census that never converges. Watcher-miss counts are status facts. Comparing their trend belongs to the soak lane, which
does not record it yet, and never fails a pull request. The rolling-heal correctness and work-counter tests
run per pull request through the whole-package feature-enabled host job. Hash
authority itself is **review-held**: no lint or suite yet forbids a stat comparison from
reaching a conclusion, so the invariant holds by review until one binds it, which is exactly
the case this part's own rule warns about — a review-held invariant rots quietly.

---

## Part II — The crate map

**Governing law: a crate boundary is earned** — by an effect seam, an enforced invariant,
heavy-dependency isolation, or a standalone future. Anything else is a module. This is the
crate-level face of one-obvious-path.

Fifteen product crates (including the composition root), three development crates, one
shipped binary. Every crate carries a one-line **membership rule**. *The rule, not the current
content list, is what reviews enforce against* — a crate's contents are evidence about the
rule, never a substitute for it.

This document describes the whole target shape. The workspace holds only the crates that
have been earned so far; a crate's absence from `Cargo.toml` is not an absence from this
contract.

### The crates

| Crate | Owns | Earned by |
|---|---|---|
| `norn-wire` | **The vocabulary** — request params, reports, typed plans, findings, trust states; the verb registry also owns effects, mode requirements, summaries and params schemas for derived surfaces. Pure types: no I/O and no effects; the logic they hold is the vocabulary's own grammar — parsing a name, a path, a target, a cursor; rendering a cursor; judging a continuation; sorting a candidate list — never a vault's or a store's. **A name a request carries is a grammar here, not a string**: the vault name, whose read path is its constructor, so a name that crossed is a name that parsed. **Four path grammars sit beside that name**, each with its read path as its constructor: the vault root, the schema source a vault's schema is read from, the directory a client asks a question about, and the document path. **The document-path grammar is written once, here** (`PathProblem`): every reader of a document path — the wire's `DocumentPath`, the store's index key and directory prefix, a schema's creation-rule target — refuses by it, so a path a request or a plan carries is one the store can hold, and a spelling that names a document only once tidied (`./a.md`, `a//b.md`) is refused rather than tidied. A folder or file path names a place on disk at the spelling the tree lists, which that grammar does not govern, and keeps only its floor: not empty, not rooted, no NUL. **The glob grammar is the wire's too**: the one pattern language a `/`-separated name is matched by, `Pattern`, whose caller names at every match whether a literal ASCII letter folds case, lives beside the path part that carries a glob, so a request's path glob and a schema's path and tag sets are read by one grammar. Matching costs at most the pattern's length times the subject's. A whole-segment named capture `<name>` is read only where a caller asks for it (`parse_capturing`), and binding a subject answers unmatched, one binding, or two bindings that differ, within the same pattern-times-subject bound. Whether several glob sets share a document path is one exact check (`sets_share_a_document_path`): a product of the sets' automata with the document-path grammar's, so a path no document could stand at is no witness, costing a constant times the product of the sets' weights — each set's sum of its globs' lengths plus one — which its caller bounds before asking. **The tag fold is the wire's too**: `fold_tag`, the one per-character Unicode lowercase every comparison of two tag names reads, in the schema's facet, the store's tag rows and a request's tag part alike. **A link's addressing and its health are the wire's too**: the one addressing selector reads a link's family, protocol and target — a protocol other than `vault` and a Markdown target opening with a URI scheme addressed elsewhere; the family taking the target text — a wikilink's as written, a Markdown destination's with its query cut off and each segment percent-decoded, a decoded separator naming nothing — and the form choosing where it is read from alike in both families: `vault://` and `/` from the vault root, `./` and `../` from the holder's folder, anything else a suffix address ([ADR 0040](decisions/0040-a-link-resolves-as-obsidian-resolves-it.md)) — and the health rule judges a link by resolving it first: addressed elsewhere is not judged, one document or vault file is healthy, more are ambiguous, and zero candidates is broken, except that a path target beneath an unreadable-directory mark is not judged when it resolves to nothing; suffix addresses stay judged over held names, and anchors on vault files and names-only documents are not judged. The document extension a vault file is read as a document by is the one the addressing reads. **A projected content column distinguishes known from unknown.** Every content column of `DocumentRow` — fields, body, links, headings, blocks, tags and findings — uses the shared typed carrier `Content<T>`. A broken document answers unknown(unreadable) for every requested content column except findings, distinct from a column not projected (omitted or `null`) and a known empty value. Section, Block and standalone content-collection Gets use the same carrier and unknown state. Links, headings, blocks and tags pages carry `Content<Page<T>>`; findings pages also carry `Content<Page<FindingRow>>`. Known content is carried as `{"state":"known","value":…}`; unknown content as `{"state":"unknown","reason":"unreadable"}`. Findings remain known for an unreadable document, including its unreadable-document finding; before relations complete, readable documents carry unknown(loading) findings. Loading links keep their syntactic facts with `health: "loading"` and `targets: null`. The reason enum, `UnknownReason`, is `#[non_exhaustive]`; it admits `unreadable` and `loading`. This is a breaking wire change, reflected in the JSON schema and every workspace consumer. **The registration is a wire shape too**: the four fields a registered vault is spelled by — name, root, schema source, poll backend — are defined here, and the registry entry `norn-config` projects into its file is that same type rather than a second shape with a conversion between them. A finding's candidate head is **one type**, carried alike by the finding row and the ambiguous-target refusal: at most **5** candidates in deterministic resolution-ladder order, and the total they head. The bound is wire shape, it is checked on the way in as well as on the way out, and it holds at rest in the findings table too. **A finding judged against the schema rules is bounded the same way**: it cites the rules contributing to the constraint it breaches by one rule-set identity, which every response carrying the row resolves once per set, and carries the offending value as a value head — its first **256** bytes cut at a character boundary, its whole length and its `sha256:` hash — checked on the way in and held at rest by the same constant, so its bytes grow with neither the rules it cites nor the value; the combined expectation it breached never rides it. **Every enumerable code lives in one registry here** — refusal codes and finding kinds alike — under one grammar: a flat `namespace/what-happened` string is what a client branches on, a nested typed reason is structure inside a code rather than a code, a note a layer files about its own reading of one document is not a code and does not cross this seam, and an advisory `detail` string is prose no client matches on. The refusal registry holds **five namespaces**, and which one a code sits in is decided by what the fact is about: `host/` is a fact about the host's serving of an entry, `vault/` a fact about the requested vault's content or control files — every outcome of a reload that ran included — `engine/` a fact about that vault's engine, `request/` a fact about the request's own shape, independent of the vault it names, and `serve/` a fact about the server's own handling of the request before any verb runs, each of whose details carries nothing. **The hello and the drain request are wire shapes too** ([Part III](#the-hello-and-the-drain-request-v1)): their v1 request and answer types, the build identity, and the one builder of the bytes the hello's MAC is computed over, which the host and every dialer call on the same answer, so the two halves cannot drift; the MAC itself is computed above this crate, which takes no cryptographic dependency. So is the one lowercase hex codec a stored secret, a bearer, a nonce and a MAC are written in. **Addressing, request scope and a vault address are wire types**: a verb names whether it carries a vault address — required, none, or optional — the scope a request is answered from follows from that addressing and whether an address was carried, and a request names its vault by a registered name ([ADR 0033](decisions/0033-every-vault-operation-requires-a-registration.md)): there is no address by root. **A cursor is a typed envelope rendered as one opaque string** and read back through that same type: a client passes it back unchanged and branches on nothing inside it. A finding kind also carries the scope its findings stand at, so whether a document row at a subject withholds a finding is one answer the producer and the client read from the same registry. **A plan is a wire shape too**: the operations a caller authors, each a closed, typed kind and its fields, and the resolved plan a preview answers with — the vault's root identity as an opaque string only the wire's constructor builds, one transition per file between two states, each absent or a `sha256:` content hash, and the conditions its planning read — beside the forecast and report an apply answers with and the codes it otherwise ends in. **A written value is typed, and a frontmatter operation names its documents by `path` or `where`**: the author's value is the plain JSON value of its shape — null, a boolean, an integer, a finite float, a string, a list or an ordered map — written exactly and never coerced by the schema, and a target is exactly one of a path or a non-empty predicate list that planning expands into one operation per matched document. A plan carries a `force` that lets an introduced schema violation through, and the forecast and the applied report list each violation it let through, in the `forced` list, in the shape a refusal carries. A plan refuses a field it does not know, at every depth, where an answer drops one: a plan flows into the host, where a dropped field would weaken a check without a word. | Params and reports are defined exactly once; CLI flags and MCP tool schemas are derived renderings of these types. |
| `norn-text` | **The syntax of a vault document, never its semantics** — frontmatter parse / lossless edit / serialize, headings, sections, both link families (wikilink and inline Markdown, an inline image being the Markdown family's embed, one fact shape carrying family, protocol and title, from which the resolution mode derives — protocol first, the target's form second, per ADR 0040), `#tag` syntax (body tokens with code-span exclusion, plus the frontmatter tags shape). Frontmatter string values are scanned for wikilinks only. Pure functions over strings; answers "what does this document say", never "what does it mean" or "is it right". **A frontmatter block is read only up to an authored byte bound** (`FRONTMATTER_MAX_BYTES`), because the YAML scanner behind the seam is quadratic in block length on nested flow collections; a block past it is refused unparsed, so what a block costs to read has the ceiling the bound sets rather than growing with the block's own length — a ceiling, not a flat cost: inside the bound a nested block still costs about two orders of magnitude more than an ordinary mapping of the same length. Inside the bound, reading an ordinary mapping is **linear in its key count**, and so is deriving every field's strings back out of it: both places a block's keys are all resolved — the field split, over each scanned key line, and the text derive, over each field — go through a by-key view of the parsed mapping rather than a scan of it, and the soak lane bars both shapes by taking one whole block against four blocks of a quarter its keys. The `#tag` family graduates past syntax in two steps, in that order: the facet belongs to the vault schema's content model and binds with it, which is landed, and the query surface that reads the facet — whose shape the verb charter decides — comes after. Syntax stays here either way: what a document writes is this crate's, and whether the vault declares that name is the content model's. | The one-parser invariant — every consumer reads documents through one grammar. Carve-out future: the serde-based frontmatter path can be replaced by a purpose-built parser without surgery elsewhere. |
| `norn-fs` | **Everything that touches the vault filesystem, and nothing that doesn't** — walk, read, stat/fingerprint, the two-phase write protocol — **stage** each target (an anchored check of its before-state, and a write's content fsynced into a shadow, holding no handle afterward — a create's or a replace's content either held bytes or a streamed copy of another vault file, reached by the same anchored descent and held to the hash the transition names), then **publish** it after checking the root, the shadow and the target again, or **judge** it without staging it — staging's own anchored look at the root, the folders and the target, answering as staging would and writing nothing, which is the look a preview runs; of a copy's source it shares the refusals no byte of the source decides — the name's shape, a linked folder, a link or a non-file at the name — and leaves the source's state, absent or at other bytes, to the plan's own transition on the source — over four transitions (a create published by a rename that never replaces, a replace by a rename, a remove by an unlink, and a respell, a case-only rename on a root proven to fold), a create's missing folders made just before its rename and emptied folders removed on request, and each publication's folder syncs reported as typed durability, the per-entry flock primitive, the watcher as a subscribable stream of typed filesystem facts (debounced, coalesced, atomic-replace aware) and the build authority a from-zero build captures fresh from its subscription, recording accepted roots within a 1,024-root bound, letting the build take its open window’s roots, and withdrawing in full on coverage loss, rescans, schema or control-path facts, or bound overflow, with per-directory child install denial withholding coverage there alone and parent attribute changes restoring it, and **the one path-spelling normalization point** — case, dot-prefix, redundant separators, and an absolute path's canonical spelling: links taken where the filesystem resolves it, the rest kept as spelled — so every consumer compares normalized identity instead of deriving its own; the watcher alone anchors its roots in the filesystem's strict resolution, where a path that does not resolve is a refusal rather than a spelling. Case-insensitive identity folds ASCII case only, and only where the root proves it folds; a volume's wider fold — Unicode case, or the normalization APFS also ignores — is outside the contract, and on such a root a document's identity is the spelling the tree lists, so a spelling only the volume resolves names no document. **Reaching a caller-supplied path on a folding root confirms each component's spelling**: a stat there answers for every spelling the volume resolves, so each name is confirmed at the spelling its folder lists and the path is answered at those spellings — a spelling a case-only rename retired reaches the entry at its rendered name, so what a consumer derives through it lands where a walk lands. The write kernel confirms a target's spelling the same way before staging and before publication. **On a volume that names an entry by the spelling it stores — APFS and HFS+ on macOS — a confirmation is one stored-name query** of a descriptor on the entry, so it costs the same whatever the folder's width. Every other folding volume (Linux casefold, exFAT, SMB) reads the parent's listing until it finds the name or reaches the end, which is O(siblings) per component in time and nothing in memory, since the listing streams and holds one key; so does an entry the query cannot open — a link, a special file, a file without read permission. A root that tells spellings apart pays neither: the stat is exact and nothing more is asked. **A vault's own mechanism files are part of "everything that touches the vault filesystem"**: the maintainer lock file and the shadow home — one of each per registration, keyed by data base, channel and vault name, the data base at its canonical spelling so every spelling that takes one lock keys one home — rather than among documents. The lock file is in the norn data root; the home is under the data root too unless the vault is on another filesystem, where it falls back under the vault root carrying that same key, so two registrations over one root stage into two homes and neither sweeps the other's. Making a fallback home keeps the fallback out of git from inside norn's own directory rather than by editing a file of the vault's: it writes `.norn/tmp/.gitignore` holding `*` where nothing stands at that name, leaves whatever does stand there as found, and no sweep removes it nor does the walk read it, so the vault's schema and config beside it stay committable. Whether the vault ignores that fallback is answered here too, by a narrow rule the crate owns and documents rather than by git's matching: that self-ignore, standing at its own path with exactly norn's bytes, answers ignored whatever else the vault holds; otherwise the vault's root `.gitignore`, and whether a `.gitignore` stands in any directory along the fallback home, from `.norn` down to the home itself, any of which — a missing or altered self-ignore's place among them — answers not ignored. Creating, reading, writing and sweeping them is `norn-fs`'s, and so is discarding a registration's shadow homes under its maintainer lock when its maintainership ends — a home is taken only where a directory stands at the home's own path: a link at the home's last component is left, links above it resolve as the path does, and a home that is a registered vault root stands — no other crate reaches them. Whether a home's shadow can be renamed into a folder outside the vault — a data-root home on that folder's filesystem, never the in-vault fallback — is answered here too, for the one write that lands outside a vault root, a schema read from an outside `schema_source` ([ADR 0034](decisions/0034-a-schema-write-lands-where-the-registration-reads-the-schema.md)). Watcher coverage includes the canonical vault tree recursively; its parent non-recursively; the parent of each registration-owned symbolic-link name in the registered root chain; and, when the configured schema source is outside the vault, its parent when no earlier edge reaches it. A link event rechecks the complete registered root and ends coverage only when it no longer resolves to the covered identity. The subscription's canonical root is the operational authority for every attachment read. Filesystem facts only; not a general event bus. Behind an off-by-default feature, so a shipped build has no reader for the variables that arm it and nothing in it can be armed, sit three sibling fault seams and one adequacy switch. The fault seams are each widened once at their own boundary — the write protocol's at its public staging and publishing entry points, never at a judgment, naming the position a change fails at and how, the publication it fails in by ordinal, and a foreign writer acting inside a publication, which is what a child that dies mid-write is arranged through; the watcher's at watch establishment, naming a registration that refuses, an event stream that fails or reports its path set lost, and a synchronization boundary that never arrives; and the walk's at a walk's construction, naming what one entry's paging stat, document open or directory listing meets — the name gone, the name holding another kind, a per-path denial or I/O failure, or process-resource exhaustion. Each reads the arm from the environment the process was started with, each appends to one record file — which belongs outside every watched tree, since it is written while coverage is live — and a record's `seam` field says which of the three fired. The adequacy switch arms no fault and records nothing: it turns off publication's second reading of a replace's or a removal's before-state, so a suite shows that a drift refused after staging is refused by that reading and no other check. Behind a second off-by-default feature, which a crate turns on only in its dev-dependency on this one, a normalizer under a case behavior a test states rather than one a root proved, so another crate's suites judge identity rules on a folding root from any host; a shipped build names identities only under a behavior its root proved. | The second effect seam; heavy-dependency isolation for the platform watcher backend; churn semantics unit-testable in-crate against a temp tree. Which backend wins is invisible outside the crate: no other crate learns it. |
| `norn-db` | **The mechanics of running a SQLite database, and no domain content at all** — connection ownership with the pragmas a schema is designed to be read under, the DDL fingerprint over a statement list the caller hands over, the pinned-scalar `meta` pattern the mechanics keys live in, the store epoch a database carries from creation to discard, the open ceremony every derived database runs over those parts — connect, take the mechanics verdict, and create, adopt or rebuild from zero with a typed reason — changeset transaction discipline, damage typing at the driver seam, the `EXPLAIN` plan handout with the columns SQLite's authorizer reports each explained statement reads, and the database file's own lifecycle — its parent directory, the file, and the sidecars a journal leaves beside it. **No other crate opens a SQLite connection**, harness included, and this is the one crate manifest that declares the driver — the workspace root pins its version and its features. What a statement list means belongs to the crate that hands it over: nothing here reads a document, a vault, a wire type or a lane, and the verdict over a client's *own* pinned keys is taken by the client through the ceremony's adopt hook. Behind the same off-by-default feature its clients carry, so a shipped build carries none of it, the driver-seam arrangements a suite reaches a rung through — the page cap an open applies, the busy a pinned-scalar read reports, and the record of every statement SQLite begins on a connection, which a suite plans out of band to hold what an operation ran to a plan bar. The same feature gates an explicitly armed, bounded timing recorder for caller-owned static labels; it retains inclusive aggregates and anomaly counts, and carries no domain label vocabulary. **The at-rest inspection** runs the open ceremony's mechanics verdict and a client's own verdict over a sealed read-only connection that creates nothing: an absent file is reported absent, and a database with no shared-memory file is opened immutable so no write-ahead log or shared-memory file appears. It answers what an open would do — keep, create or rebuild, with the reason — and does it to nothing ([the installation check](#the-installation-check)). | The substrate seam, earned by the second database consumer: without it either every lane-2 engine re-grows rebuild, fingerprint and damage machinery for its own sidecar, or the lane-1 crate learns the mechanics of lanes it should not know exist. See [ADR 0022](decisions/0022-one-crate-knows-sql.md). |
| `norn-store` | **An SDK for talking to SQL** — the lane-1 DDL, migration machinery, the four pillars (FTS5, findings, field projection, migrations), write-through increments, from-zero names, content and structure steps followed by committed full-text batches and an atomic trigger install and mark clear, the stem trigram index (a lane-1 projection over the document path, maintained in the changeset and keyed by the derivation version) and its similar-stems read, what the database-side heal rungs mean for derived state, derivation counters, the early-admission table (`early`) naming the construction step whose end admits each read shape — a shape it does not name is served only at `Ready` —, the read builders (wire params → emitted SQL; the find, count, validate, describe and get builders — the validate builder's findings read back kind-first as a page, or merged into one path order as the batch a repair plans a document at a time —, the links-to shape over the link index, the resolution change set's judgment of what each link a plan reaches resolves to before and after it, the links one document holds beside the content hash they were derived from, read by its path without its body, the repair-advisory reads — distinct-key seeks, a key's types and containers, the document union of spellings, and rule first matches through find's own builder, including its in-process excluding path filter —, the reads a repair follows an out-of-band move through — at most two tombstones a wikilink suffix names under the comparison key, the deaths at a normalized complete path — at most two by an indexed equality seek on `tombstones_path_key` on every root —, and at most two live documents holding a content hash, none reading a quarantine death —, the canonical frontmatter projection one document holds beside its content hash, read back typed by its path without its body, and the search builder's lexical floor are built, beside the candidates a search's vector rung is restricted to — a find's pages, reading a `resolves` part as a search does — the two bounded statements an unfiltered vector rung reads the snapshot through — which of a set of paths it holds, and how many feed rows stand past a pair of generations — and the hydration of a fused ranking's hits through a find's one hydration) with the snapshot read handles they run on, and the sub-fingerprints a document row is stamped with at the write that derives it, because the canonical frontmatter projection they hash exists nowhere above this crate, the feed-read handle — the read-only surface a lane-2 engine consumes the feed and its fetches through, reporting the death floor read in each page's snapshot beside the store epoch its source was minted for —, the death prune — passes of units bounded by the logical rows they read, which mark the at most two deaths the move-following reads return for each `link/broken` finding, read in filing order through a partial index over those findings, into a kept set in the writer connection's temporary database, catch up on the broken findings filed since before each removing unit, count the live documents and walk back from the newest death at or below the pass's upper bound, counting every death, to fix for the pass the cutoff past which unread deaths exceed that count, and then delete in feed order, up to the generation the pass fixed at its first unit, each death that set does not hold and that neither the host's read-through generation nor the cutoff keeps, every phase resuming by an exclusive keyset seek, raising the death floor in store meta in the same transaction and taking no write generation — and, behind an off-by-default feature, so a shipped build carries none of it, the arrangements the induced-failure suite reaches a rung or a refusal through from outside, among them the out-of-band `EXPLAIN` of a statement the driver's record holds. That fence also exposes the substrate timing recorder to orchestration and a read-only startup-state audit: semantic normalization and SQL stay here, the substrate opens the sealed snapshot, and the external harness checks emitted document hashes against source bytes. It is `norn-db`'s first client and owns what the derived database *means*; connection ownership, the DDL fingerprint, the pinned-scalar mechanics, the store epoch, the database file's lifecycle and the open ceremony over them are `norn-db`'s, reached through that API. What the store hands that ceremony is its statement list, the mode its file lifetime depends on, the path order its rows are derived under, and the derivation version the deriver names for the derivation that writes them, each of which an open under another value rebuilds over — the store records and compares the version and knows nothing of what changed; what it reads back is which heal rung the state was at. Its verbs translate cleanly to SQL; no business logic beyond how queries are composed, save the two exceptions below. [ADR 0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md) rules one rule of its own into it: link-health judgment, run in SQL and filed inside the changeset. A from-zero build inserts provisional names through the ordinary merge, at most 2,048 per transaction. Its content step fills the row once and writes frontmatter facts; its structure step scans the stored body without reopening a file and appends body facts at the frontmatter link and tag counts recorded in TEMP progress. The content and structure routines take arbitrary bounded document sets; stage selection belongs to the vault pass. Refused spellings wait in TEMP until content settles the rendered place, and one walk account closes after content. Host chunks stay bounded by the changeset size inside transaction groups of at most 2,048 documents, with rollback on drop and no savepoints. A rare unreadable path closes its group and uses the ordinary increment. Non-unique secondary indexes are built from the create ceremony’s DDL, one transaction per index, at the end of the step whose readers need them and before that step’s boundary publishes. A named set stays maintained row by row from the start: indexes a step already seeks, and indexes whose bulk-built packing would cost steady-state writes more than an ordinary build’s; both sets, and the reason for each member, are defined beside the create DDL. Unique indexes, primary keys, and every index on findings and their auxiliary tables, directory marks, rule sets, tombstones and content quarantines stay because construction maintains those rows incrementally. Finish restores any absent deferred index before checking the schema digest. A from-zero build defers re-decision and judges every stored link once after structure; it then indexes stored bodies, including NULL-body names-only rows, by document id in host-sized batches with at most 2,048 documents per transaction. Document writes are refused from the first full-text batch until the closing transaction installs the triggers and validates the recorded schema digest. WAL autocheckpoint is 10,000 pages during construction; the opened value is restored after the closing commit, then a truncating checkpoint runs before the ordinary reconcile. A busy checkpoint is counted rather than refused. Synchronous and cache size stay at their opened values; subsequent changesets re-decide the links they reach and file the link-health findings themselves, under the declaration the host hands it beside the entries; every other finding stays the host's to decide. The second exception is the similarity measure: the stem fold, the padded trigram set, the Jaccard score, its cutoff, the least shared count the cutoff implies and the optimal string alignment distance live in one `norn-store` module, which the stem trigram index is written by and the repair planner's suggestions and `did_you_mean` score by, so the index and the score cannot disagree about what a trigram is. Describe's declared sections are the exception that runs no SQL: they are read from the pinned content model in memory, and run no statement. A finding citing schema rules is filed under the one rule set of its fingerprint holding exactly those names, with one finding-to-rule row per rule copying the finding's key so a validate selects by rule through an index, and keeps its offending value as the wire's bounded head, hashed at the write. A findings row records the kind it was handed, and a link-health finding records a kind `norn-wire` names for it: **finding-kind vocabulary is `norn-wire`'s**, and the store stores it rather than defining it. The store's at-rest judgment answers the installation check with the rebuild its own open would make over the schema version, DDL, digest, epoch, unfinished construction and derivation, writing nothing — not even the mode an adoption records. | The first effect seam. Read builders live here because the `EXPLAIN` gates test the builder's emitted SQL — store schema and queries co-evolve or they drift. |
| `norn-embed` | **Text in → vector out, model identity explicit** — the embedding trait with `(model id, version)` first-class in the API; the deterministic stub is the default build; the real pinned runtime compiles only behind the release/soak feature. Never touches the vault or the database, never decides anything. Its one permitted effect is the opt-in machine-local weight fetch/load, at a path the host injects **from `norn-config`**; fetched weights are integrity-pinned by a static manifest compiled into the crate, mapping `(model id, version)` to a sha256 digest and a source URL. A blob's on-disk name carries its digest, and verification happens at fetch, so an unverified blob never appears under a name anything loads. A fetch failure or a digest mismatch refuses with a structured reason: semantic search stays un-enabled, and nothing else degrades. Acquisition is an explicit installation-scope act, never lazy inside a query and never inside a vault request, and a vault enabled before its weights are present runs its engine self-disabled with a typed reason (both target shape: no fetch exists today, the stub embedder needs no weights, and the carrier arrives with the real-model runtime behind the release feature). A model upgrade is a release-time manifest change plus a migration of derived vector state, never ambient upstream drift. | Heavy-dependency isolation (the model runtime stays out of every development build), and a structural guarantee that inference cannot reach findings or plans. |
| `norn-semantic` | **The first lane-2 engine — semantic search over a sidecar database.** It consumes the store's change feed through consumer-owned cursors recorded in its own sidecar (`norn-db`'s second client), triages a fed row by its body sub-fingerprint before fetching anything, embeds changed bodies through `norn-embed`, retracts deaths, and answers vector-nearest over what it holds — a streaming scan that scores only the paths its caller admits and holds at most its limit's rows, whatever the vault's size; the host names that limit — a search's rung depth, and on an unfiltered search a capped margin of the drain lag in feed rows, which the host counts on its own snapshot and takes as the cap where the engine's read-through generation stands below that snapshot's death floor, so the engine reads lane-1 through the feed-read handle alone. A moved store epoch is a reconcile and a rescan from the start of the feed — content-addressed rows make the rescan recompute only what changed — and so is a death cursor that has not read through the store's death floor, the highest generation of any death the death prune has removed; a reconcile records the write generation its first page read beside its epoch and cursor, never starts over because of the floor, and on completing records that generation itself as read through beside the epoch it observed, reconciling again where the floor passed it meanwhile, an epoch reconcile included ([ADR 0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md)). The sidecar records its model: an open under a moved model rebuilds from zero, the migration floor, and rows are keyed `(path, model id, model version)`, never by a main-database rowid. Freshness is not identity: each feed records a watermark — the store's write generation read before the page that completed it, qualified by the store epoch — and an answer's freshness is the worse of the two judged against the store reading it was taken beside, rescanning across epochs; every committed sidecar mutation takes the next sidecar revision, and the `(sidecar epoch, revision)` pair is what identifies the state an answer came from. Coverage is counted, never scanned: a census, an embedding-free second reader of both feeds with cursors of its own, keeps one sidecar row per readable document with its body hash, and every census row and every vector row that moves adjusts the two pinned counts — readable documents, and those whose held vector was derived from the hash the store holds — in the transaction that moves it, so a step's counting cost follows the rows that moved; a step reads at most one census page of each feed, the counts are exact at the snapshot in which both came back short and otherwise stand at the last whole count, a new store epoch empties the census and its last whole counts, and a census that has not read through the death floor empties and counts again, recording its first page's write generation and never starting over because of the floor, as a reconcile does, while its last whole counts stand; while a recount runs its death cursor raises no read-through generation; a count that reaches the end of both feeds where its final page reads a floor at or below what the census had read through (for a recount, its first page's write generation) records the write generation read before that page, as a drain's watermark, and the census's read-through generation counts it, and a recount whose final page reads a higher floor counts again. Eventual consistency is the stated contract, and the bar that holds it is exact: a settled drain equals a from-zero recompute over current lane-1 rows, values included, proven with the deterministic stub. The sidecar's at-rest judgment answers the installation check with whether an open under a given model keeps the sidecar or rebuilds it, and why, writing nothing; `Settings` names the keys of a section it does not read, so a check reports them as ignored. | The lane-2 proof ([ADR 0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md)): feed discipline, sidecar lifecycle and the convergence bar exercised end to end with no model runtime. The host composes it: config delivery records the enabled section and the engine as preparing, the engine opens in a background unit on the host's background lane after the publication that committed that delivery, and its drain runs on that lane through the delivery's own feed connection — a read-only `FeedSource` that `norn-store` mints from the live store with no I/O, one WAL snapshot per page — never in a lifecycle leg and never through the attachment's `Store`. Legs that commit lane-1 work owe the drain and never run it, and vector-nearest answers through the host's semantic capability. The drain runs one step at a time (`Engine::step`, `PendingPage::embed`, `Engine::commit`): a step reads one page and fetches the bodies it must embed in one snapshot, embeds them holding nothing, and commits the page and its cursor afterwards, discarding a page the sidecar moved past meanwhile. A step is one counted page, and so is the reconcile a moved store epoch owes: it checks held paths a page at a time and records the new epoch as observed only on the page that completes the pass, so a step or a crash part way leaves the old epoch observed and the pass resumes, or starts over where the store has moved to yet another lifetime. |
| `norn-config` | **Configuration shapes with no vault I/O** — the machine-local layout, the registry file, the transition ledger, bearer tokens, the loopback endpoint convention and its resolution, the machine settings file `config.toml`, the channel lock, and the pure parsers for both per-vault control files: the config envelope, and the vault schema's **content model** — the declared fields, each with its type (`text`, `number`, `boolean`, `date`, `tags` or `link`) and optional shape (`single` or `list`), the declared tag facet, the path rules including the ambiguity-ignore set, the **schema rules** ([ADR 0035](decisions/0035-a-schema-rule-selects-documents-by-their-frontmatter.md)), and the creation rules and inbox with the template grammar they are written in, whose placement rules are refusals at schema read. The schema declares no folders. A schema rule is named and carries a description and a severity, `error` or `warning`; its selectors — frontmatter values compared by one equality key (a tag key, which is the `tags` carrier whether declared or not or a key declared `tags`, under the tag fold; a typed key by its typed value; a `link` key by the wikilink as written with its alias dropped, read through `norn-text`, so the target, protocol, anchor and case are all kept; any other key exactly as written), a `match.path` glob whose whole-segment `<name>` captures each bind one segment, and excluded globs; and its constraints — required, forbidden, a closed set, a length limit and allowed paths — with the fixes declared on them ([ADR 0039](decisions/0039-an-unquoted-frontmatter-wikilink-is-the-link-it-spells.md)): a required field's default, a forbidden field's rename or removal, a closed set's synonyms and an allowed-paths route, a default or route reading the clock tokens and its own rule's captures through the template grammar's `{{path.<name>}}`. A value that does not read as its key's declared type or shape matches no selector. The `tags` carrier is compared as tags under every declaration, so declaring it `link` is a refusal at schema read. Rules judge themselves at schema read: a fix that fails its own rule, a closed set that holds a wikilink (a closed set on a `link` field, or a member, a synonym's written side or a synonym's target holding any wikilink the text layer parses, an embed included: a link is an address, and a set of addresses is drift), an allowed-paths neighbourhood whose product automaton could pass a fixed ceiling, a rule whose allowed paths admit no document path, and a conflict between rules that select together on every document either selects are each a refusal. The ceiling is judged before any walk over allowed paths, and every such walk — a route against its own rule's allowed paths, one rule's allowed paths alone, or a group of rules that always select together — weighs no more than the ceiling, so a schema read costs at most one bounded walk per route, per rule with allowed paths and per such group — a declared limit, since no budget spans walks and globs built of hundreds of wildcards take about a second a walk; allowed paths share a path only where a document could stand at it. Which rules select a document, the combined constraint those rules state together, the judgment of a document against the field declarations and that combined constraint — one finding per field, constraint kind and offending value, a list judged element by element, a value of the wrong type or shape judged by that alone, an empty combined constraint one rules-conflict in place of the findings it makes unanswerable — and the rule defaults a created document takes to a fixpoint are pure functions of a path, a frontmatter, one clock reading and the model; selection, a value's shape and an element's type, length and closed-set membership are each read one way, by selectors, schema read and judgment alike. Judgment walks a set of two or more placement rules' allowed paths only where a document's path is not admitted, to tell a misplacement from rules allowing no document path in common — a lone rule needs no walk, since schema read refused it if it admits none — and the verdict depends on the set alone, so the model memoizes it per set — a memo that is no part of the model's identity and is safe under concurrent readers — and a derivation pays each walk once per set, not once per document: a declared limit, since a walk at the ceiling over globs built of hundreds of wildcards takes about a second, while globs of ordinary length take microseconds. Judgment tallies its work as logical counts no statement counter sees: rules evaluated and selected, selector terms evaluated, constraint entries combined, the declaration bytes those terms and entries hold, constraints judged, glob characters matched, placement walks, their weight and verdicts reused, and findings minted; the defaults fixpoint tallies the same way the rules it evaluates and selects, its rounds, the fields it fills and the paths it binds, and reads the clock the host hands it only where a default reading a clock token is proposed for a field or compared with a filled value. The fill of the templates is a pure function of the variables, one local clock reading the host supplies, a sequence number and a rule's captures, and never reads a clock itself. Beside the parsers stands each control file's **migration ladder**: the version a file states and one text-transform step per version, walking a file up to the version this build reads and refusing a rewrite that would lose a comment of the file it rewrites. Both ladders ship empty. The host supplies both files' bytes to those parsers, and the model is a pure function of the schema bytes, so its identity is the schema fingerprint and two holders of one fingerprint hold one model. The token file holds a **set of tokens keyed by label**, not one token: rotation adds a second label and removes the first. Every stored token is valid, and a label names one token so it can be revoked; labels carry no scope. **This crate stores tokens and mints none**: it holds no randomness, and the host is the one mint site. It holds the freshness rule a holder of the parsed set checks once per request (`WatchedTokens`), which is the one way anything outside the crate reaches the token file's fingerprint — device, inode, size, modification time and change time, taken without following a link, with the wall-clock moment it was taken: one fingerprint while the file is unchanged, settled and a set is held, and on a change a second fingerprint, then a read, whose refusal is held as the fail-closed state rather than the old set and read again at every check while it is held. A held fingerprint is **racy** until the file's later time, modification or change, stands 3 s before the moment it was taken — the coarsest filesystem tick in common use, FAT's 2 s, with a margin — or while that time is after the moment, and an unchanged racy fingerprint is a change, since a second same-size edit inside one filesystem tick leaves every field of it as it was: a holder reads at every check within 3 s of a change and settles back to one fingerprint once the file has. The holder reports what each check cost and whether the set was replaced; the counters, and any index built over the set, are the serving side's. Every read of the token file opens it without blocking and without following a link at the name, refuses anything but a regular file by its descriptor, refuses a file over 1 MiB as unreadable, and refuses an empty stored secret as corrupt; a mutation whose result would pass 1 MiB writes nothing. A refusal of the token file names a label, a key or a type, and never a secret: a TOML error is reported by its line and column alone, since the parser's own message can quote a value and a secret written unquoted is one. **`config.toml` is parsed here and written nowhere**: its `[endpoint]` table is what the channel's endpoint is resolved from, for the host and the client alike, over the channel's compiled-in default; its `[serve]` table holds the serving settings ([Part III](#request-flows)); and a `[client]` table holds the client's. **The channel state directory** (`StateDir`) is the third machine-local base, beside config and data: an absolute `XDG_STATE_HOME`, or `$HOME/.local/state`, then `norn` or `norn-dev`, with no fallback into the data directory. It holds **the auto-launched host's private log** (`machine::host_log`): `serve.log` and one previous file, `serve.log.1`, rotated before a line would carry `serve.log` past 5 MiB, so a channel keeps at most 10 MiB of it; the directory is `0700` and both files `0600`, a looser one refused rather than tightened, each file opened without following a link and without blocking on a FIFO; and one `.lock` beside the log serializes every writer, so hosts of one channel starting together neither both rotate nor push a file past its bound. The host writes it and the client names it and opens it once before a launch. **The channel lock** is a lock file in the channel's machine-local state, built on this crate's `.lock` idiom — the `O_NOFOLLOW` open and the identity recheck — in a non-blocking variant that a host takes before any other start-up work and holds for its lifetime. It records nothing: it says that a host serves the channel, not where. Three read-only checks serve `doctor`'s installation half, the third being `HostLog::inspect`, which gives `HostLog::prepare`'s verdict on the state directory's and the log's modes without creating either, refuses where a launch could not create the directory, the lock or the log, and otherwise reads an absent directory or log as not made yet, no fault; the other two are presence checks: whether the channel's config directory stands (`machine::config_directory`), and whether the token file is absent, holds no token, or holds one a dialer presents (`tokens::presence`). Neither check creates files or returns secrets. The directory check reports the path type. Only the token check enforces the private access rules of a token read. Every machine-local path is channel-qualified, and no API takes a channel. The vault name, root, schema source, and poll backend grammars are `norn-wire`'s and are re-exported here, as is the token label grammar that keys the token file, as is the glob grammar's `Pattern` that the schema's path and tag sets are read by, and so is the registration those four fields make: the registration is the wire's, and the registry file projects it, so a registry entry and a registration are one type rather than two shapes and a conversion between them. The vault config parse also names the top-level keys it passes over, so the installation check reports them as ignored without a second parser. | The one owner of configuration shapes that both sides of the client and host boundary use. Vault file access stays in `norn-fs`. |
| `norn-host` | **The protocol-blind orchestrator** — registry semantics (the serving set and its registration verbs `vault register`, `vault unregister` and `vault set`), vault entries, lazy attach, explicit per-vault reload, retained reload diagnostics, config dispatch, the worker pool, and the background lane beside it. It reads both vault control files through `norn-fs` and parses both through `norn-config`, so no YAML or TOML reader lives here. The default schema is `.norn/schema.yaml`; `schema_source` can select another file, but a schema file belongs to one registration: it lets a vault keep its schema elsewhere, not share one. A `vault register`, or a `vault set` that moves the schema file the registration is served under — by its source, or by its root where it has none — is refused `host/shared-schema` where that file, the `schema_source` or the default beneath the root, is the file another registration uses. The comparison is by file identity, so two spellings, a link or a hard link cannot slip past; a file nothing stands at yet is compared by the spelling its existing ancestors resolve to, a link that dangles now followed to where it will point. A write to a vault's in-vault default rewrites the file any registration sourcing it reads, and `vault migrate` is to rewrite the active schema wherever it lives, so a shared file would let one vault's write rewrite another's. A sharing a hand edit of the registry file already made is `doctor`'s to name, and it does not refuse an edit that leaves the file where it was. Where no `schema_source` is registered and nothing stands at the default, the schema reads as the empty file — the declaration that declares nothing, at the fingerprint of no bytes — and the entry carries the advisory that the schema is absent; a registered `schema_source` that names nothing refuses as a schema that cannot be read. The optional config is `.norn/config.toml`. A schema whose declaration this build cannot read refuses a reload and is never pinned; an attach over one stands, pins nothing, derives nothing, and publishes the cause as the entry's trust. The store retains the active schema bytes, fingerprint, and generation, and a deriving act reads the content model back off that pin, so the declaration a document is judged under and the fingerprint its findings are stamped with come from one set of bytes. The host retains both active control-file fingerprints, and, beside each vault's engine slot, the reading of the engine section its last config delivery carried — absent, disabled, malformed, or enabled — which a refusal that no engine stands carries with it; a status renders a vault the host holds no delivery for as undelivered. `vault status` and `doctor`'s registry half are lifecycle observations rather than reads: each entry is observed under one hold of its gate with no reader, no demand lease and nothing scheduled by the observation itself — the demand it publishes, its retained facts and its engine's report are that one instant — a park is reported in band rather than refused, and the roll-up both answer with is computed once from the same per-entry statuses. Writes another caller left for the gate's next hold — a demand lease going back, a read's pin, a queue slot a refused send gave back, and the verdict on damage a read met, with the rebuild it schedules — run first in whichever hold comes next, an observation's among them, so an observation reads them landed and may be the hold that publishes a read's damage and schedules its rebuild. The roll-up names one cause once: an untrusted state telling the last reload failure is named as that failure, and `doctor` leaves a duplicate-root park to the registry problem that names the duplicate, and the park an entry raises when it cannot read its root's identity to the registry problem that names that root missing or unreadable. Past the gate a status reads only the vault's own files: the two control files of an entry serving active fingerprints, judged against the fingerprints taken in that instant, and, where the entry's last attachment staged shadows in the vault-local fallback, norn's own self-ignore in it, the vault's `.gitignore`, and whether one stands along the fallback home, so whether the vault ignores the fallback is read when it is reported, the self-ignore in place keeps the report quiet with no file of the vault's edited, and a deleted or altered self-ignore warns until it or the vault's `.gitignore` is corrected, with no attach between. Nothing of the derived store is read. `doctor`'s registry sanity pass is its one reading of a root's identity, and it names registrations that use one schema file as a shared-schema problem, leaving to the duplicate root the default schema file of a root the names share. The host keeps the advisories an entry's last attachment met — the default schema absent, the vault-local shadow fallback in use, and the first links, bounded, its last walk of the whole vault passed over, recorded again by every reconcile — past that attachment's release. Every leg that commits lane-1 work records the store's epoch-qualified write generation on the entry and that the vault's engine owes work, and a reconcile, reload or recovery that fails records it at its end, since work it committed before failing is work no drain reached; a status judges a standing engine's watermarks against that reading, so it reports the engine trailing work a drain has not reached, as a search would, and reports it rescanning where its read-through generation stands below the reading's death floor; a death-prune unit that raises the floor records that reading too, and leaves the engine owing work where the raise passed the read-through generation it was handed. Beside that freshness a standing engine reports its embedding coverage — how many documents the store holds readable and how many of them have embeddings over their current content, counted by the engine at the store state its last unit's page was read from or, while a count catches up over more than one census page, the last whole count, which an engine opened again reports too — which the slot's report carries like the watermarks, and which is `null` until a unit has counted whole, and again from a new store epoch until it is counted whole; freshness stays the lag signal. The engine's report is kept beside its slot and updated by every delivery, by the initialization that installs the engine, and at the end of every hold of the slot a background unit takes, so a status reads it without the slot's lock and never waits behind a unit. A leg delivers config ahead of its publication, so the entry commits what the delivery left — the section reading and the slot's report — beside the store reading it recorded, in the gate hold that publishes its fingerprints, and a status reads that committed delivery: the fingerprints, the section and the engine it reports are one instant. An enabled section's engine reports `preparing` from its delivery until its initialization ends; `off` remains a section that asks for none. It names the derivation version a store's rows are written by, and opens every store under it; a digest of the rows a pinned corpus derives from zero, pinned beside that version, fails when derivation output moves and the version does not. **Wire in, wire out**: a plain library with no sockets, composing `fs` + `text` + `store` + `embed` + `semantic` (+ `config`). It never touches vault bytes directly. Every job keeps an account of its filesystem reads — the write kernel's reads of a plan's targets and shadows among them — changesets, and ladder rungs, and of the statements the reader mint of its publication ran under the entry gate; an apply job's account holds what its one snapshot ran as well. It composes one semantic engine per enabled vault. The config dispatch that delivers a section validates it and records the engine as preparing; it opens nothing. **No semantic work runs on a leg, and none holds the claim**: every leg that ends holding a consistent lane-1 store — the increments, every heal including the store rebuild whose new epoch a cursor must not sleep through, and the config-only reload — records that the engine owes work, wakes the background scheduler, and publishes its `derived_through` or `Ready` without waiting for it. The owed work runs on the **background lane**: threads of its own, `LifecyclePolicy::background_threads` of them beside the `worker_slots` of the shared worker pool (production one), that serve owed derived stores from a coalescing set the scheduler fills at each ask, one background turn per store at a time — units until the background turn budget is spent, checked between units, one unit always run — with a store still owed going to the back of the set, so one store's backlog cannot starve another's; the lane counts its turns' units beside the longest turn's clock. A turn feeds only while its entry's read stance is serve or settle, read under the entry gate before each unit, so a from-zero build, a recovery that does not rebuild and a published damage verdict each pause it until a publication returns the stance, and a settling reconcile does not. A unit is the initialization — model setup holding no lock, then the sidecar open or creation, inspection or rebuild under the slot lock — or one drain step: under the slot lock it checks that its delivery and store lifetime are current and reads one page through the delivery's feed connection, minted in the gate hold that commits the delivery and closed when the delivery or its store lifetime retires; it embeds holding no lock; and under the slot lock again it checks currency and commits, or discards its page. A unit takes no claim, no attachment and no entry gate across its work, so it runs alongside its vault's reconciles and applies. Damage a feed read meets enters the read's damage judgment for the store lifetime it read, and an environmental refusal leaves the work owed, with the scheduler asked to ask for that store again after a short fixed backoff, as it is after a turn that unwound. A unit settles only the owed work recorded before its snapshot, so an owe a leg records while the unit runs is never lost. Outstanding semantic work holds no demand and does not defer an idle detach, and a later attachment resumes it under the then-current delivery. **A result installs only while its delivery and store lifetime are current**: a detach, a disable, a replacing delivery, a rebuild's discard of the store and host shutdown each take the slot lock, mark the delivery retired or its store lifetime gone, take the engine and the feed connection out and close them, and only then go on — a detach to release the maintainer lock, a rebuild to discard the store — so a disable, a replacement, a teardown, a detach and re-attach under the same section and store, and a store replacement each refuse a late result, and a retirement waits for at most one hold of the slot lock, never an embedding. Host shutdown starts no unit, retires every delivery and waits for each lane thread's unit in flight. A search takes a ticket before the slot lock: the lane yields the lock to every ticket issued before it came to the lock, and a later ticket waits until the lane holds it, so a vector rung waits behind at most one hold of the lane's and continuous search never starves it. Vector-nearest answers through the host's semantic capability, which a standing engine slot gates. The `search` verb composes that capability through the read seam, so a search's vector rung answers only for an entry the read seam answers — `Ready`, or the healing of an entry that has derived every fact a settling read met — beside the snapshot its hold established: the vault's enabled set — the lexical floor always, vectors where the delivered section enables them — is resolved against one sample of the engine taken under its slot lock with the answer, and every vector refusal is one typed composition over the engine's refusal and the delivered section. The vector rung never answers a document the snapshot does not hold, on either of its two paths: a filtered search scores only the documents its conjunction admits on that snapshot, drawn first through the store's candidate pages, so its scan holds at most `RUNG_DEPTH` scored rows and the admitted set it is tested against is held whole, in proportion to the documents the conjunction admits; an unfiltered search takes no admitted-set pass — its scan holds `RUNG_DEPTH` rows and a margin of the engine's drain lag in feed rows, counted on the snapshot past the engine's watermarks and capped at the authored `VECTOR_MARGIN_CAP`, each kept row then checked against the snapshot by path, so it holds at most the depth and the cap at any vault size, and a lag past the cap leaves the rung short of its depth, advised in band with how many it delivered; each rung contributes at most `RUNG_DEPTH` candidates, a two-rung ladder is fused by reciprocal rank under the authored constant `RRF_K`, and a fused page's cursor names the ladder and the sidecar revision sampled with it. Engine refusals are retained as the engine's own diagnostic and never fail a leg. Nothing catches a panic at the engine call itself, and what it leaves depends on where it escaped. Inside a nearest answer, on the caller's thread, the engine is borrowed and the panic is the caller's: it stays in the slot and the next answer reaches it again. Inside a background unit it unwinds that unit's turn, which the lane catches at its seam, so the lane thread outlives it: an engine borrowed for a unit's hold stays in the slot with the feed connection the unit had out, the unit's work stays owed, and an engine taken out for the sidecar-damage rebuild is abandoned, so every later reading is the self-disabled state. Inside a leg the unwind is caught one frame out, at the worker seam that runs the leg — and a watcher poll's is caught per entry inside the dispatcher tick. One cleanup reconciles the entry from what it is holding: the leg's claim ends, the pin the entry recorded for that leg goes back, coverage the entry still holds reaches `detach` through the release every teardown takes while coverage that went with the unwinding stack is accounted for as released, the per-vault engine slot is given back where no `detach` runs for it, and the identity an attach claimed against the root is given back. The entry then stands untrusted for the unwind, holding nothing — unless a park stands over it, which is the wider fact and is not overwritten. The release answers no demand lease of its own: a re-arm would send the work that just unwound again under the conditions that unwound it, so one `demand` call buys one attempt and the next `demand` is what serves the entry again. A panic inside `detach` itself never reaches any of this: every call site catches it inline and completes the release it is part of in the same call, and the catch calls `discard` on the ops implementation over that same panic, so a failed detach gives its own residue back rather than leaving it for a worker-seam cleanup that never runs, or a slot for a later leg to find still occupied. The one span outside all of this is a panic taken under the entry gate lock, which poisons it: the entry is unreachable from there, and the file's uniform stance is that nothing under that lock panics. Every drop that takes the gate reads through that poison on every thread, unwinding or not; so does every write left for the gate's next hold, a refused send's give-back of its queue slot among them; and so does every drop that reads the serving set, which a removal or replacement meeting a poisoned gate poisons before it changes the map. The host's destruction is one: it tears the poisoned entry down like any other, giving back whatever coverage the state the panic left still holds, and completes for every entry after it. A dispatch gives a refused send's queue slot back only after the job sender's lock is released, so a poisoned gate never poisons the sender. The worker slot and the dispatcher thread both outlive the leg, so one poisoned vault stalls neither the pool nor the polling, reaping and dispatch retries of any other. Each of the dispatcher tick's four steps — the trimming of idle readers, the idle reap, the watcher polls and the retry of dispatches a full queue refused or a read left unsent where it found the entry gate held — is caught on its own as well, so an unwind in one skips neither the steps after it in that tick nor any later tick: a detach the reap scheduled and did not send, like a job the retry did not reach, stands as its entry's marker until the first retry to find room in the queue sends it, which is a later tick's where the queue is full, and every step passes an entry whose gate is poisoned by rather than stopping at it. **No poll tick starts background work.** One background scheduler thread keeps every background deadline — the claim-bound ones, a rolling heal due or a pass in progress, the shadow sweep's age, and the death prune's 10-minute clock, which starts one period after attach and makes a pass due only where a death was recorded past the last pass's bound, a `link/broken` finding was filed or discarded since it began, or it kept a death for lane 2 alone and the read-through generation has risen since, or a pass in progress, and the lane's, the store's verification due — and receives every wake: an attach, the commit of an engine delivery, a commit that leaves the engine owing work, a publication that returns the read stance from refuse to serve or settle, a leg that brings the death-prune deadline into being for the first time (the one clock a leg brings earlier), and the release of a claim on a marked entry. A wake is contentless and kept while the scheduler is busy. At each wake or deadline the scheduler asks every entry under its gate; each entry's ask, with the dispatch of the leg it schedules, is caught on its own, an entry whose gate is poisoned is passed by, and each turn is caught whole, so one vault's unwind stalls the scheduling of no other: where a claim-bound slice is due it schedules a maintenance leg under the claim's scheduled marker — over coverage in hand, a free claim, no release in flight, no teardown due and no rung owed — or marks the entry, and a full queue leaves that marker to the dispatcher tick's retry. An entry marked for a due slice contributes no deadline until the claim carrier's next gate-opening move wakes the scheduler, which asks again; the mark stands across the leg the scheduler schedules, so that leg's release hands the entry's next deadline back. An ask clears a mark only where it read the clocks over parked coverage, or the entry accounts for none; a mark kept while a leg holds the coverage still contributes the entry's deadline as it stood before the leg. A leg that leaves background work owed or brings a clock earlier marks the entry as it sends its wake, and an ask that finds the coverage out with a leg leaves a mark standing: that ask reads only the clocks as they stood before the leg, so the leg's release wakes the scheduler again to read the clock the leg moved off the coverage handed back. The clocks are read off the coverage onto the entry, so a slice that comes due behind a held claim is seen, and an entry accounting for no coverage keeps none: the release that leaves it unattached ends its clocks and the next attach starts them. A reconcile or maintenance leg that ends with maintenance due hands the claim on to it, as the trust model's rolling heal states. Where an attached entry's stance feeds and its store owes lane work, the ask puts the store in the background lane's set; a lane deadline that has come is owed work rather than a deadline, and the lane thread hands the store's next one back to the scheduler as its turn ends, so an idle store comes due again with no wake. **The store's periodic verification is one lane unit**, hourly for each attached store, bound to the store lifetime an attach or a rebuild opened: the read-only checks over one snapshot of a read-only connection of its own, then a `VACUUM INTO` through a second read-only connection that writes a copy of the store into its derived directory, and the full-text check on the copy, which is removed on every way out and, where a crash left one, at the next attach or before the next copy. It holds no claim, no attachment and never the store's writer, so a write never waits for it. A damage verdict, the copy's included, is judged for the store lifetime it read — the verification's own binding answers for it, since the entry records a store reading only where an engine is composed — and schedules the rebuild; a refused verification is no verdict and comes due at its interval. A rebuild's discard, a detach, an unwound leg's give-back and host shutdown stop a verification in flight — its retirement mark set, its statement interrupted, a progress handler reading the mark — and wait for it to return before the store goes or the maintainer lock is given back; a stopped verification is no verdict. Each death-prune unit takes from the host the read-through generation, the lower of the semantic engine's and its census's, each derived only from what that reader recorded in the store epoch, and nothing read where either recorded nothing; there is none only where the vault's configuration turns the engine off or the host composes no engine, so `norn-store` never depends on `norn-semantic` ([ADR 0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md)). A maintenance leg runs its units — the shadow sweep, then one rolling-heal slice, then death-prune units, which run only where link health is admitted and wait for no quiet entry — under the lifecycle policy's background turn budget, whose production value is 100 ms, checked only between units and with one unit always run, so its units hold the claim and a worker slot for at most the budget plus one unit, and the leg holds them beyond that only to drain the watcher batches observed meanwhile; the host counts the legs' units beside the longest leg's clock. The engine slot's lock tolerates its own poison in every case, and so does the attach gate the cleanup sweeps — a map written one whole entry at a time, whose poison must not kill the cleanup that reads it. Whether a panic should always self-disable the engine is decided when an engine-side induced-failure seam exists to arm one. Every path that gives an entry's resources back gives the engine back with them. The host answers every read verb through one read seam, and a read compiles against the content model its attachment built off the store's pin; a refusal met in the store, the sidecar or the host's data directory is told without its path, and one about the vault's own files names the vault path the caller registered. The write verbs `set`, `edit` and `new` compile their requests to operations and answer through the one `apply` seam, and a planner reads a `where` target through the find builder, in process, on the request's one snapshot rather than through a query of its own. The `induced-failure` feature exposes `norn_host::migration_fixture` so host and process tests use the same schema and config migration steps. Under its off-by-default `evidence` feature, which `induced-failure` implies, it exposes a read-only, process-cumulative reading set with no fault seam: the job account and the per-request tallies (`Host::evidence`, measured per request through `Host::tallied`), read by the serving layer's counters route ([Part III](#the-endpoint-the-bearer-token-and-the-hello)). **The installation check's judgment is the host's** ([Part III](#the-installation-check)): given the directories, it reads the token file's format, the registry and each registration's root and control files through the readers an attach uses, has the store and the engine judge their databases at rest, and classifies each registration, holding no lock and opening nothing writably. | The composition seam: sole subscriber of filesystem facts, sole caller of store increments, sole executor of plans, sole dispatcher of config sections, and sole composer of engines. |
| `norn-mcp` | **MCP semantics, no transport** — derives ordered, grouped tool definitions and prepared revision-specific list bodies from `norn-wire`; reads each `/mcp` message's envelope as raw fields, classifies its revision from its metadata and headers, answers the constant methods, and composes every JSON-RPC error with its status, gives every tool result its status, and owns the mode-given and bad-arguments refusals and their wording; splices a tool's mode into a call's raw arguments, and composes a wire report or failure into a tool result from its bytes. Pure functions, unit-testable like `norn-text`. Its `serde_json` reads with the workspace's `raw_value` feature. | The derived-renderings owner for the MCP surface; protocol shape quarantined from both orchestration and plumbing. |
| `norn-serve` | **The HTTP surface and the host process it runs in** — the entry `norn serve` runs, which is the one way a host process starts ([ADR 0053](decisions/0053-one-host-per-channel-started-only-by-norn-serve.md)): the channel lock taken through `norn-config` before any other start-up work, the takeover of an auto-launched host by an explicit start, the bearer token minted at first start, the serving socket on the channel's resolved loopback endpoint, the auto-launched host's idle exit, and the bounded drain on SIGTERM. In front of the routes stand the hello, the one exchange the bearer middleware admits without a bearer ([ADR 0054](decisions/0054-a-client-verifies-the-host-before-it-sends-a-bearer.md)), and the bearer middleware, whose verification and freshness read the token file through `norn-config`. Behind them stand two routes: the native wire route, wire params in and wire reports out, dispatched to `norn-host` but for the token commands, which this crate answers from the token file through `norn-config` since it is the mint site; and MCP over Streamable HTTP at `/mcp`, translated by `norn-mcp`. The route's readiness retry is this crate's, and so is the server log: on stderr for a foreground host, and in the channel's private `serve.log` (through `norn-config`) for an auto-launched one. The takeover dial and the drain request are its own too: it runs its own hello and wire route through a minimal HTTP client of its own, so it has no edge to `norn-client` and needs none. Above the protocol, whatever accretes later is this crate's (TLS when a real remote consumer exists, rate limits). It holds no verb logic but the token commands', the one exception named above: it routes, authenticates and translates. The architecture gate holds its dependency edges; that it only routes, but for that exception, is held by review, since a dependency graph cannot prove it. Its third-party dependencies — the operating system's random source the token is minted from (`getrandom`), the HMAC the hello answers with (`hmac` over the workspace's `sha2`, which also digests a presented bearer), the constant-time comparison a bearer is checked by (`subtle`), the minimal HTTP client the takeover dial speaks, hyper 1's low-level `client::conn::http1` on the same runtime, and the process calls the standard library does not name (`libc`: the signal mask, `sigwait`, a signal's inherited disposition, descriptor inheritance and `_exit`, in one module, the crate's only `unsafe`) — are declared with a rationale in its manifest; they are not workspace edges and the allowlist does not name them. So is its HTTP stack, hyper 1 on a current-thread tokio runtime. No async type reaches `norn-host`, whose calls run on ordinary threads; that is the lasting rule, and it does not keep tokio and hyper in this crate: `norn-client`'s hello dialer runs on them too. What runs today is the whole host process: the serving settings read, the channel lock taken, waited for and taken over from a verified auto-launched host, the start-bound watchdog, the `default` token minted where the file holds none, the registry read and the host built over it, the port probe, the bind and `listening`; the hello and the bearer middleware in front of every path, behind them the wire route serving every verb through `wire.rs`'s `dispatch` on two fixed blocking pools, `/mcp` serving every served verb but the native-only token commands as MCP tools in both revisions through the same run, with a per-request wrapper composed from `norn-mcp`'s functions, the drain request, the counters route, the lock-name recheck, the auto-launched host's idle exit, the signal thread, and the bounded drain every stop runs. The `channel-live` feature forwards to `norn-config/channel-live`. The optional `counters` feature enables the counters route and `norn-host`'s `evidence` feature. The `induced-failure` feature forwards to `norn-host` for the drain tests. The same feature lets tests pause after directory resolution and select the test migration steps. Shipped builds omit these hooks. Its `serde` dependency reads a mutation's vault off its body before the body is parsed whole. **The installation check's process entry is here too** (`check`): it reads the directories and the serving settings and validates them into the host's policies exactly as a start does, then hands the directories to the host's judgment and returns the typed report, with no lock, bind, mint or host constructed ([Part III](#the-installation-check)). | The serving effect seam; it keeps HTTP-layer growth and the process lifecycle out of the orchestrator. |
| `norn-console` | **CLI presentation** — adapts Rust Loom's help, output views and diagnostics to shared conventions. It emits generated text without adding markup, renders previews and recovery documents and asks for confirmation through `loomcli-prompts`. Its inputs are generic, with no workspace dependencies. | One rendering boundary independent of the wire vocabulary. |
| `norn-client` | **Everything outside the host** — argv → wire params; loopback routing to the channel endpoint `norn-config` resolves — the channel default or `config.toml`'s `[endpoint]`, or a `--port` or `--config` for one invocation — with no endpoint file and no discovery handshake; the token read via `norn-config`; the hello, run as the first exchange of every connection it opens and verified before it sends a bearer; auto-launch (connect-or-spawn of `norn serve` with the auto-launch marker — the same artifact's one host entry point, always a separate process — dialing again after a lost launch race); projections of wire reports onto `norn-console` conventions; the stdio-MCP shim (JSON-RPC framing only; the MCP rendering lives in `norn-mcp`; every connection it reopens runs the hello again); the token commands (`norn token add`, `list` and `revoke`), each a request to the host, which mints, on the native route only; and the machine-local verbs: self-update (which takes over an older auto-launched host and asks for an older explicit one to be restarted), service install (whose unit runs `norn serve` and touches no token), `completions`, `manpage`. The CLI provides `serve`, the document reads `find`, `search`, `get`, `describe`, grouped `count` and `validate`, the [document plan commands](#cli-plan-approval-and-recovery), the eight vault management commands described below, [`doctor`](#cli-doctor), and the [token commands](#the-endpoint-the-bearer-token-and-the-hello), over the connection lifecycle described in [Connecting, launching and waiting](#connecting-launching-and-waiting): auto-launch, re-dial, progress checks, the stall interval and `--timeout`. The client declares them in one Rust Loom grammar, translates inputs directly to wire types and projects answers through `norn-console`. It also provides `mcp`, the [stdio MCP bridge](#the-stdio-mcp-bridge). The local `completions` and `manpage` commands walk that same grammar and pass their output to the console's exact-text view. Service management and self-update are reserved. Its third-party dependencies for the hello — the random source its nonce is drawn from (`getrandom`), the HMAC it checks (`hmac` over the workspace's `sha2`), and the HTTP client stack it dials over, hyper 1's low-level `client::conn::http1` on tokio with `hyper-util` and `http-body-util`, one connection per dial and no pool — are declared with a rationale in its manifest; they are not workspace edges. `serve --check` renders the installation report it receives through the check entry the composition root hands it, and reads no registry, vault or database itself. | The always-routed enforcement seam (see boundary invariant 1). |
| `norn-trust` | **Release-manifest authentication** — the signed release-manifest format (version 1), the compiled-in stable and nightly trust roots and revocation list, and the one verification order: an OpenSSH signature (SSHSIG, Ed25519, fixed namespace) over the exact manifest bytes under a root pinned for the class the caller expects, then the manifest's fields against the fixed product, release origin and repository ID and against the caller's class, version, target and minimum version, then the archive's length and SHA-256. A key that arrives with a release confers no trust, and no input names a root; disposable test roots compile only behind its `test-roots` feature, which a release build refuses. A **dormant carrier**: nothing in the shipped binary calls it yet, and no workspace crate depends on it. Its consumers are the installer and `norn self-update`, which must authenticate a package before they extract, run or replace anything; until they land, its tests are its seam, together with the bootstrap verifier `scripts/release/bootstrap-verify.sh`, which reads the same format and pins and is held to the same verdicts. `docs/release.md` specifies the format and the trust policy. | One verification policy shared by every path that installs or replaces an executable — installer, updater and publication rehearsal — kept apart from the vault, the host and the wire, so trust in a download cannot depend on the code it is about to replace. |
| `norn` (bin) | **Composition root only** — wires `norn-serve` and `norn-client` into the single shipped artifact. `norn-client` parses argv; a `serve` command is handed to `norn-serve`'s entry, which runs the host process in this process — a process entry, not a request — and every other command, `serve --check` included, runs in `norn-client`, to which the root also hands the check entry built from `norn_serve::check`. The two crates share no type, so the parsed `serve` arguments cross here field by field. The build script records the version (`NORN_RELEASE_VERSION` when set, otherwise the package version), full source commit, dirty flag and target. The bin passes the version and short commit identity (`-dirty` for a changed tree, `+unknown` without Git) to `norn-serve` for the v1 hello. It supplies the identity and full build facts to `norn-client` as `Build` for verification and offline `--version` output. Its `channel-live` feature forwards through `norn-serve` to `norn-config`. Its `counters` feature turns on `norn-serve/counters`, so a test or nightly build of the binary serves the counters route; a shipped build leaves it off. Its `induced-failure` feature forwards to `norn-serve` so process tests can hold an apply at a write stage, pause after directory resolution or exercise test migration steps. Shipped builds leave it off. | Distribution: one artifact for self-update, service install and auto-launch alike, each of which runs `norn serve`. |
| `norn-fixtures` (dev) | **The deterministic vault generator** — the same `(profile, seed)` produces the same tree, byte for byte, up to the filesystem's own filename normalization. Six realism knobs: body-length distribution, ambiguity-class size `k`, link density, directory shape (tree depth and fan-out, root placement, placement skew, leaf-name shape), non-Markdown clutter, symbolic links by species (in-vault file, in-vault directory, dangling, outbound); heading density is a field of body shape, and document count is the profile's own scale. A profile asking for symbolic links **refuses to generate** where one cannot be created — asked of the build before the target is touched, and of the filesystem under the output directory before the tree is written — rather than emitting a tree without them. Self-contained leaf; its writer is its own. See [ADR 0002](decisions/0002-fixture-determinism-and-calibration.md). | Shared by tests, per-PR gates, and the soak lane; never ships. Writing temp trees is its job, so (with testkit) it holds use-site allows for the filesystem rule. |
| `norn-testkit` (dev) | **Assertion helpers and harness scaffolding** — counter, `EXPLAIN`, work-bar and size-independence assertions; the two-store equivalence comparator and the operational-validity leg beside it, with the fidelity seam a comparison's verdict is recorded through; the derived-rows digest a pinned corpus derived from zero is held to beside the derivation version; the churn driver, whose seeded workload families a host suite applies to a live tree; the architecture gate; the build-subject guard, whose build script records testkit's own OPT_LEVEL and effective rustflags as the workspace proxy and whose runtime scan refuses profile and optimization overrides. It also owns the non-shipping `norn-process` command. That command registers one development process group before it releases the workload and removes the group on every controlled end. Suites execute as integration tests in the crates they exercise, and a suite whose subject is workspace-wide data lives with that data in the `norn` bin package: the argv corpus, which additionally needs the built binary cargo only makes reachable there. | Enforcement machinery lives once: helpers here, suites with the subjects they exercise. |
| `norn-workspace-hack` (dev) | **Development feature-unification crate** — an empty library whose off-by-default `unify` feature declares the third-party target and build/proc-macro features unified across `cargo test --workspace`. Referenced only from `[dev-dependencies]`, with zero workspace edges and zero default dependencies, so shipped builds and `--lib` checks activate nothing from it. | Eliminates zero-edit Cargo feature-unification rebuilds between `--workspace` and `-p <crate>` test invocations without polluting shipped `[dependencies]` or `[workspace.dependencies]`. |

Two membership rules deserve emphasis because they are the ones most often eroded by
convenience:

- **`norn-client` is deliberately excluded from `init`.** A verb that scaffolds
  configuration inside a vault is making a vault request, so its disposition belongs to
  the **verb charter** — not to the machine-local verb set.
- **The shipped CLI uses Rust Loom.** All direct Loom dependencies pin one exact
  crates.io release, recorded with its checksums in the lockfile. Loom parses and routes commands.
  `norn-console` owns the single rendering boundary and adapts Loom's views and
  diagnostics. `norn-client` projects wire types onto those views. Developer tools
  keep their own argument parsers.

### Dependency allowlist

Arrows point at the dependency. Leaves at the bottom; nothing points up. **This graph is the
allowlist** — the complete set of permitted workspace normal-dependency edges.

The allowlist is exhaustive, and that is the contract: **a new edge is a deliberate edit to
this table, never a side effect of adding an import.** An edge that is not here fails the
architecture gate whether or not it points somewhere sensible.

```mermaid
graph TD
  bin["norn (bin) — composition root"] --> serve["norn-serve"]
  bin --> client["norn-client"]
  serve --> mcp["norn-mcp"]
  serve --> host["norn-host"]
  serve --> wire["norn-wire"]
  serve --> config["norn-config"]
  mcp --> wire
  host --> store["norn-store"]
  host --> wire
  host --> text["norn-text"]
  host --> fs["norn-fs"]
  host --> embed["norn-embed"]
  host --> config
  client --> wire
  client --> console["norn-console (norn-agnostic)"]
  client --> config
  store --> wire
  store --> db["norn-db"]
  config --> wire
  config --> text
  fixtures["norn-fixtures (dev)"]
  hack["norn-workspace-hack (dev)"]
  trust["norn-trust (dormant)"]
  testkit["norn-testkit (dev)"] -.-> fixtures
  testkit -.-> wire
  testkit -.-> store
```

Written out, the permitted edges are exactly:

| From | To |
|---|---|
| `norn` (bin) | `norn-serve`, `norn-client` |
| `norn-serve` | `norn-mcp`, `norn-host`, `norn-wire`, `norn-config` |
| `norn-mcp` | `norn-wire` |
| `norn-host` | `norn-store`, `norn-wire`, `norn-text`, `norn-fs`, `norn-embed`, `norn-config`, `norn-semantic` |
| `norn-client` | `norn-wire`, `norn-console`, `norn-config` |
| `norn-store` | `norn-wire`, `norn-db` |
| `norn-semantic` | `norn-db`, `norn-store`, `norn-embed` |
| `norn-config` | `norn-wire`, `norn-text` |
| `norn-testkit` (dev) | `norn-fixtures`, `norn-wire`, `norn-store` |
| `norn-wire`, `norn-text`, `norn-fs`, `norn-embed`, `norn-console`, `norn-db`, `norn-fixtures`, `norn-workspace-hack`, `norn-trust` | *(none)* |

Nine crates are leaves with zero workspace dependencies, and no crate depends on `norn-trust`
yet: the edge from its first consumer is a deliberate edit to this table when the installer
lands. `norn-store` depends on
`norn-wire` and `norn-db`, and `norn-config` on `norn-wire` and `norn-text`: the store's API
takes typed facts rather than raw documents — parsing happens in host orchestration — the
substrate under it is a leaf that knows SQLite and nothing about vaults, and every grammar
a registration is written in is the vocabulary's. The schema's `link` field type reads a
string as a wikilink, and compares two links by one key, through `norn-text`, the one reader
of link syntax (invariant 10); the store gains no edge for it, because the host hands the
store the schema's link reading in the field declaration, as it hands a typed order, and the
store applies it and reads no link syntax. The registry file is keyed by the vault
name, and each registration records a vault root, a schema source and a poll backend: all
four grammars cross the client/host seam as well as sitting at rest in that file, so they
are parsed once in `norn-wire` and re-exported here rather than re-spelled at each end.
All four edges point at leaves, which reach nothing themselves. The `norn-config` edge to
`norn-text` does widen who may reach the document syntax: under this allowlist `norn-client`
and `norn-serve` reach `norn-text` transitively through `norn-config`. No
invariant forbids that, and the shipped binary carries `norn-text` anyway through the host it
composes.

### Boundary invariants

Thirteen invariants. They are not all carried the same way — some by an absent dependency
edge, some by a lint, some by review until a rule can express them. The
[enforcement posture](#enforcement-posture) section describes those three postures; the
authoritative mapping of invariant to mechanism is the harness's code, not this document.

1. **`norn-client` never depends on `norn-store`, `norn-host`, or `norn-serve`.**
   Always-routed is therefore true by construction: no client-side code path can open a
   database or serve in-process. The two crates meet only inside the composition root, and
   the only channel between them is loopback HTTP speaking `norn-wire`. Always-routed's
   scope is **vault requests**; the machine-local verbs (self-update, service lifecycle,
   `completions`, `manpage`) are the named exception class — they touch no vault and no
   database, and the absent edges are what makes that permanent. The installation check
   (`serve --check`) is not a vault request and no channel between them: the composition
   root hands the client's `serve` command a check entry that runs the serving side's
   startup validation in this process and returns a `norn-wire` report, so the client
   renders it without reading the registry, a vault or a database
   ([The installation check](#the-installation-check)). Preparing a version change
   (`serve --prepare`) is the second such entry and likewise no vault request: it hands
   the reviewed report and its approvals to the serving side, which either sends them to
   the running host on loopback or runs the host's preparation under the channel lock, and
   returns a `norn-wire` receipt; the client reads neither the registry nor the transition
   ledger ([Version transitions and first use](#version-transitions-and-first-use)).
2. **`norn-host` drives the substrate; `norn-store` implements it.** These are separate
   claims, about different things:
   - **Driver calls live in `norn-db`.** No other crate's code opens a SQLite connection;
     that is the lint's subject, and `norn-store` is inside it — a domain crate composes SQL
     and hands it to a connection it did not open. The harness is no exception:
     `norn-testkit`'s `EXPLAIN`, counter and equivalence assertions run through
     `norn-store`'s own API, which exposes what they need, so testkit opens no connection
     itself.
   - **Among product crates, `norn-host` and `norn-semantic` alone link `norn-store`** — the
     host as the lane-1 writer and the holder of the read-only snapshot handles its reads
     answer from, the engine as a feed reader through the read-only feed-read
     handle — and `norn-host` is `norn-semantic`'s one dependent, so in the shipped
     artifact everything that reaches the substrate reaches it under the host's
     composition. `norn-testkit` also depends on `norn-store`, but it never ships.
   - The host is likewise the plan executor: one applier, per invariant 4.
3. **`norn-wire` has zero workspace dependencies and zero effects.** Nothing crosses the
   client/host seam that is not a wire type — no untyped JSON value, no JSON-in-a-string.
4. **One plan vocabulary, one applier.** Mutation verbs and the repair planner both compile
   to `norn-wire` plan types; the host's single applier executes all of them. A second
   execution path is a defect.
5. **Surface-specific parameters are defects.** `norn-client` renders wire types to flags
   and stdout; `norn-mcp` renders them to tool schemas. Neither defines vocabulary.
   Surface-specific *presentation* is fine.
6. **One render seam, owned by `norn-console`.** Verbs return data; `norn-console` owns the
   mechanisms (help rendering, palette, records display, error envelope); `norn-client`
   owns only the projections of wire types onto those mechanisms. A verb or client module
   that writes stdout or resolves color/tty itself is a defect.
7. **`norn-console` never depends on a workspace crate.** The reverse edge
   (`client → console`) is the only legal contact. This keeps the crate extraction-ready
   and keeps norn semantics out of presentation mechanics.
8. **Two vault-effect seams, and only two.** In the shipped product, `norn-fs` and
   `norn-store` are the only crates that touch a vault — its files and its derived
   database. `norn-store` reaches that database through `norn-db`, which is inside this
   seam rather than a third one beside it: only the store and the engine link it — the
   store for the lane-1 database, the engine for its sidecar — so each database keeps
   one owner, and every database runs on the one mechanism. `norn-semantic` stays inside
   the seam the same way: it reads the lane-1 database only through the store's
   feed-read handle, and its sidecar is a second derived database beside the first, in
   the same per-vault derived directory. Derivation is
   `fs.walk → text.parse → store.upsert`; application is
   `text.compose → fs.write_atomic → store.increment`. The seam governs *vault* effects
   specifically, so a crate having some other effect is not a violation of it — serving
   sockets, loopback routing and process spawn, tty, machine-local config-directory state
   and machine-local filesystem writes are each their owning crate's business. The
   filesystem table in the enforcement section maps where effects live; it, not this
   sentence, is the place that list is maintained.
9. **The fs event stream carries filesystem facts only**, from a single producer (the
   watcher). Domain eventing, if it ever earns existence, is a separate host-internal
   concern — never a rider on the fs bus.
10. **One parser.** All document syntax — frontmatter, headings, sections, links (both
    families), tags — is read and written through `norn-text`. A second interpretation of
    document text anywhere else is a defect.
11. **Machine-local state has one owner.** `norn-config` owns config-directory bytes —
    registry file, transition ledger, bearer token file, the machine settings file `config.toml`, the channel
    lock, endpoint conventions — and the channel state directory's auto-launched host log,
    and every read and write of them flows through its API,
    with one named exception: an external MCP client reads the token file's secret
    directly, so that file's path and format are a documented external contract rather than
    an implementation detail. Registry *semantics* (the serving set and its mutation verbs)
    stay host-side; config owns shape and storage. The shared dependency is not a channel:
    client–host coordination still flows only over loopback HTTP. Config's API splits along
    that seam — the **registry surface and the transition ledger surface are host-only**, which a
    crate edge cannot express and which therefore each carry a named symbol lint, while the **machine surface is shared**:
    the endpoint, which `norn-config` resolves for host and client alike from the channel
    default or `config.toml`'s `[endpoint]`, with no endpoint file and no discovery
    handshake; `config.toml` itself, whose `[endpoint]` and `[serve]` the host reads and
    whose `[endpoint]` and `[client]` the client reads, and which the host reads and never
    writes; and the token read. The token write (`tokens::mutate`) and the channel lock are
    host-side, held by review until a symbol lint like the registry's carries them. Token
    *generation* is the host's: `norn serve` mints a token at first start where the file
    holds none, and every later mint is a request to the
    host. The host decides the write happens and draws the bytes, `norn-config` performs it
    and holds no randomness, and no second byte-writer appears; a client draws only a
    verification nonce. **The per-registration mechanism files
    are `norn-fs`'s, not config's** — the maintainer lock file under the data root, and the
    shadow home under the data root too unless the vault is on another filesystem, are
    vault-effect mechanisms that follow the seam owning their meaning rather than the directory
    they sit in. Neither crate depends on the other, so each spells the file mechanics its
    own protocol
    needs; [the file-mechanics split](#two-spellings-of-the-file-mechanics-and-the-discipline-both-keep)
    records what diverges between the two spellings and what must stay aligned across them.
12. **Inference cannot reach findings or plans.** No `embed → store` and no `embed → fs`
    edge exists; vector state lives in a lane-2 engine's sidecar database, never in the
    lane-1 store ([ADR 0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md)). The
    engine that holds inferred state needs a store edge to read the feed, so an absent edge
    cannot carry that half: `norn-semantic` reads lane-1 only through `norn-store`'s
    feed-read handle, a surface with no write verb, and naming any wider store surface in
    that crate's source is the act review refuses — its suites arrange lane-1 state as
    harness, the same carve-out `norn-testkit` holds. Semantic search therefore stays a
    query surface and never a correctness input.
13. **The orchestrator is protocol-blind.** `norn-host` depends on no protocol or serving
    crate; requests reach it only as `norn-wire` types, and every refusal about a vault's
    derived state leaves as `norn-wire`'s one envelope. The host spells no reason code of its
    own for a surface to map, and it answers one instant one way: the state a caller polls
    and the completion a lease reports render the same value through the same wildcard-free
    mapping, so a refusal minted without a stance in the vocabulary is a build failure
    rather than a code invented at a call site. A `vault status` renders that same instant
    too, and the one place the renderings differ is the one the verb charter assigns: a
    lease or a read refuses an untrusted entry, while a status reports the untrusted state
    as a state, because it is what an operator asks a status about. **`HostError` is the one channel that is not
    an envelope, and it carries no reason code because it is not about a vault**: it says
    the host itself is gone, so a serving surface treats it as transport death rather than
    as a refusal to map into the vocabulary. Dependencies point downward
    (`bin → serve → {mcp, host}`), never the reverse. A protocol type in orchestrator code
    is a defect, and the missing edges make it a compile error.

### Enforcement — the graph is a gated contract, not a convention

The edge set above is asserted by an **architecture gate in `norn-testkit`**: a PR and
full-regression test that reads `cargo metadata` and asserts the workspace **normal-dependency** graph is
*exactly equal* to the allowlist above, restricted to crates currently present and evaluated
under pinned default and all-features selections. When a workspace crate first declares a
target-specific dependency, the matrix also gains a pinned `--filter-platform` selection
for that target. [ADR 0008](decisions/0008-present-crate-dependency-equality.md) records why
exact equality is restricted to crates currently present.

- A forbidden edge fails.
- **A new edge not deliberately added to the allowlist also fails.** Absence from the table
  is a rejection, not a gap to be filled by whatever compiles.
- Development-dependency edges (every crate's tests reaching testkit) are documented but
  ungated: they inherently cycle. They are omitted from the graph above, whose dotted edges
  are testkit's own normal dependencies.
- **A crate declared isolated links nothing under the default selection**, registry crates
  included. Heavy-dependency isolation — the `norn-embed` guard, keeping a model runtime out
  of every development build — is not a property of one manifest: a feature belongs to the
  dependent, so a consumer naming `features = [..]` or forwarding one of its own defaults
  pulls in whatever it reaches. The crate's own manifest test states what it asks for; this
  gate reads what the workspace resolves.
- **`norn-trust` is a leaf nothing reaches yet, and its test roots never ship.** It is not
  declared isolated — it links its signature implementation in every build — but the allowlist
  carries no edge to it, so no crate can call it before the installer adds that edge here.
  Its `test-roots` feature, the one way to name a root that is not a production pin, is held
  off a default workspace build by the feature-unification guard in `norn-testkit`, and the
  release driver (`scripts/release/build.py`) refuses a shipped graph that carries it.
- **A local crate outside the member set fails**, because an excluded crate is outside the
  allowlist, the lint ruleset and every test the workspace runs. One exemption exists, and a
  package earns it by satisfying both halves: its manifest sits under `vendor/`, **and** the
  workspace root manifest replaces a crate of its name through `[patch.crates-io]`. The
  patch table is what makes the directory mean anything — without that half the exemption
  would be a directory any path dependency could be moved into. A package satisfying both is
  one published third-party release with a patch applied, named in `vendor/README.md` with
  the capability the patch adds and what removes it. The edge to it is the third-party edge
  the registry release already carried, so it is not the allowlist's subject — while the
  isolation rule above still reads it, because what a crate links is what it links. A patch
  is temporary by construction: it exists until a published release carries the capability.

Symbol-level rules the dependency graph cannot express **escalate to lint tooling**. Which
tooling expresses them is an implementation detail, not a fixed part of this contract —
clippy's `disallowed-types` and `disallowed-methods` are the starting point, with custom
lints if configuration-level lints prove insufficient. A rule no configuration-level lint
can express yet is review-held: the wire-seam rule is today, because `disallowed-types`
cannot tell a signature crossing the seam from legitimate test and helper use. The rules:

- no `serde_json::Value` crossing the wire seam
- no SQLite connection opened outside `norn-db`
- `std::fs` disallowed workspace-wide
- no `norn-config` registry-surface use outside `norn-host`
- no `norn-config` transition-ledger use outside `norn-host`
- no `norn-fs` write entry point — `stage`, `publish`, `confirm_landed`, `confirm_staged`, `discard`,
  `remove_empty_folders` — outside the one applier (invariant 4)
- no direct stdout writes outside `norn-console`

Where clippy carries the ruleset, one workspace-root `clippy.toml` holds all of it, because
that configuration file does not merge per-crate. The crate that legitimately owns an effect
carves it out with an explicit `#[allow]` **at the use site**, which doubles as an audit
marker.

Two rules carry a tabled carve-out set. The tables below map where effects legitimately
live, and are kept accurate as effects are added — they are not the enforceable list. **The
enforceable ruleset is the harness's code**; a site missing from a table is a gap in the
table, and a site the ruleset rejects is rejected whatever the table says.

The other four configured rules carve out narrowly, and that fact is the whole map: the
SQLite rule's one carve-out is the connection `norn-db` opens, which is the seam the rule
exists to keep to one place; the registry and ledger rules' are in `norn-config`'s own suite, which
exercises the surfaces those rules reserve to `norn-host`; and the write-kernel rule's are the
applier's staging and publishing functions in `norn-host`, the applier's own suite where a
case drives the kernel directly, and `norn-fs`'s own suites, which exercise the kernel the
rule reserves to the applier.

The lint enforces these rules in production code. A test module or integration suite that
builds its own trees carries a module-wide allow for that scaffolding, which also covers any
other rule the same lint carries, so a suite is not held to the rules by the lint; a direct
call it makes to a reserved effect carries its own use-site allow as the audit marker.

Each effect a row names is one of two things. Most are **carried today** by a use-site allow
in a crate the workspace holds. The rest are **reserved** — the crate is not written yet, or
the effect inside it is not — and the row says so beside them; a row may well name some of
each. A reserved effect is as binding as a carried one, for the reason an absent crate's
membership rule binds.

**Filesystem (`std::fs`)** — effect sites:

| Site | Effect |
|---|---|
| `norn-fs` | The vault filesystem seam itself: walk, read, stat, atomic write, flock. Plus the per-registration mechanism files it owns, keyed by data base, channel and vault name — the maintainer lock file under the norn data root (created once, never unlinked) and the shadow home (created, staged into, swept, and discarded under the lock when its maintainership ends), which is under the data root too unless the vault is on another filesystem. This is the rule's home, not a carve-out. Its own suites carry allows besides, for the trees and states a case arranges and judges |
| `norn-db` | The parts of a database file's lifecycle the driver does not cover: deleting the file and the sidecars a journal leaves beside it, and preparing its parent directory. Disposable-result storage additionally uses exclusive file creation, private file and directory modes, identity checks before reopening or deleting, derived-directory discovery and recognized-name orphan sweeps. Its ceremony suite carries allows too — the scratch directory a case's database lives in, and the foreign bytes a case writes where a database would stand |
| `norn-store` | Behind the induced-failure feature, the record file a fired arm appends to — the rest of the derived database's file lifecycle is `norn-db`'s, and the rungs and modes that decide when it happens reach it through that API. Its suites carry allows too — the directory a case's store lives in, the bytes a case damages, and the sidecar a torn changeset left |
| `norn-semantic` | Its suites' scaffolding only: the scratch directories a case's store and sidecar live in. The sidecar file's own lifecycle is `norn-db`'s, reached through that API |
| `norn-config` | Config-directory bytes, and the whole protocol around them: the registry file, the transition ledger and the token file, the `0700` creation of the config directory, the `.lock` file each data file is guarded by, the temporary file every write lands in and the sweep that clears a dead writer's, and the directory fsync that makes a rename durable. Beside them, in the same directory: `config.toml`, read only — nothing in the API writes it — and the channel lock file a host holds for its lifetime, taken without blocking and recording nothing. Settings validation also reads the platform ephemeral port range (`/proc/sys/net/ipv4/ip_local_port_range` on Linux, with its default if unreadable; elsewhere, macOS included, the IANA dynamic range 49152–65535, not read live). Its suites carry allows for what they arrange outside that protocol: modes the API never writes, links planted at a name, and residue a dead writer left |
| `norn-embed` | *Reserved.* The opt-in weight fetch and load, which is not built; the crate reaches no filesystem today |
| `norn-host` | Its suites' scaffolding, which is the whole of the crate's contact today: generated trees, subprocess probes, and fixtures impersonating external editors and retargets. *Reserved* beside it: the one-shot legacy-cache janitor, which is not built |
| `norn-client` | Machine-local inputs include reading an explicit plan file and checking that an unregistered working directory exists before offering setup. The host owns vault admission and all schema access. Self-update binary replacement and service-unit install remain reserved. |
| `norn-fixtures`, `norn-testkit` (dev) | Temp trees and harness scaffolding: generated and scratch trees, the Obsidian link probe installed into a vault a person names on the command line or into a scratch tree, the sandbox a process case runs in and the artifact installed into it, this crate's own cross-process lease file, one owner-only process-registry file per supervised run, the process reaper's lock and append-only audit file, the run's output files and the job-summary file a workflow names, and the workspace's own files a gate is the reader of — `clippy.toml`, this document, and Cargo configuration files inside the workspace and outside it (workspace ancestors and Cargo home) read by the build-subject guard — and kernel state under `/proc` (process identity and boot id, recovery counts, cleanup's group-member scan, this process's own executable and descriptor listing, and the host's processor ticks) |

Two notes on that table:

- **Most of a derived database's disk contact is driver-mediated.** Queries and increments
  reach disk through SQLite; so does creating the file (SQLite creates on open) and
  rebuilding it (that is DDL). What is left over — removing a file, tearing a throwaway
  store down, preparing a parent directory — is where `norn-db`'s `std::fs` allows sit.
  Fixing the precise allow-set is the harness's job, not this table's. The lifecycle sits
  under the substrate seam rather than in `norn-fs` because a derived database is not a
  vault file: rung 3 is a database-side rung, the host chooses the mode, `norn-db` performs
  the operation, and `norn-store` reads the outcome as which rung the state was at.
- **The dev crates are not outside the rule.** One workspace-root `clippy.toml` binds
  workspace-wide and does not merge per-crate, so `norn-fixtures` and `norn-testkit` write
  temp trees under ordinary use-site `#[allow]`s. That is precisely why they appear in the
  table rather than in a sentence exempting them.

`norn-serve` is a deliberate non-entry: it binds a loopback socket, which is not a
filesystem effect, and the files a host takes or writes — the channel lock, the token it
mints, the settings it reads — it reaches through `norn-config`.

**Stdout** — write sites:

| Site | Why |
|---|---|
| `norn-console` | Owns the render seam, including Loom help, result views and exact text for generated shell scripts and manual pages |
| `norn-client` stdio-MCP bridge (`norn mcp`) | JSON-RPC frames are the protocol; they cannot route through a record renderer. One write function in `mcp.rs` writes each whole frame and its newline |
| `norn-fixtures` (dev) | Its command line reports what it generated and what it measured. Routing a dev generator's output through the product's render seam would give a leaf a dependency the allowlist forbids |
| `norn-testkit` (dev) binaries | `norn-process` reports the process groups it owns as JSON, and `norn-obsidian-probe` reports where it installed the Obsidian link probe. Neither ships, and routing a harness command line through the product's render seam would put a dev crate on the product's output path |
| `norn-fs` and `norn-host` measurement harnesses (test targets) | A probe child reports its readings on stdout and the parent test case reads them. The stream is machine-consumed and its shape is the harness's protocol, so a render seam would be reading it, not writing it |

Everything a person reads as *output* still goes through `norn-console`. The carve-outs
cover machine-consumed byte streams and the dev crates' own command lines and harness
protocols only.

**Stderr** carries rendered diagnostics through `norn-console` and a separate server log.

| Site | Why |
|---|---|
| `norn-serve` server log | What a running host says about itself — one plain-text line per lifecycle event, request lines when `request_log` is set. It is a diagnostic stream, not rendered output, so it does not route through `norn-console`; progress and status text a command renders for a person is output and does. An auto-launched host writes it to the channel's private `serve.log` instead of stderr |

#### Two spellings of the file mechanics, and the discipline both keep

`norn-fs` and `norn-config` each own their own spelling of the same three idioms: an
exclusive `flock` with a bounded ABA recheck, a temporary-file/fsync/rename durability
sequence, and a `(device, inode)` stat-identity comparison. **The split is purposeful and
recorded rather than extracted**, and invariant 11 is why it has to be: the allowlist
carries no edge between the two crates in either direction, because a vault-effect
mechanism reaching machine-local state — or the reverse — blurs the seam that owns its
meaning, and a
third crate holding the mechanics would be edges the allowlist does not carry either —
added for code that looks alike rather than for a boundary that means something.

What the two spellings say is not the same thing:

- **Waiting.** `norn-fs` never blocks. Acquisition answers `Contended` and carries the
  incumbent's diagnostics, because the caller is a host deciding whether it maintains a
  vault. `norn-config` waits, without a bound, because its caller is inside a
  read-modify-write of a small machine-local file and the wait is one other writer's
  rewrite. Its one non-blocking use is the channel lock: a starting host takes it or finds
  it held and decides, because a contended start that waited without a bound would hang
  instead of deciding.
- **Where a write is staged.** `norn-fs` stages in the shadow home under the data root
  ([ADR 0011](decisions/0011-shadows-live-outside-the-vault.md)), or — when the vault is
  on another filesystem, per invariant 11 — under `.norn/tmp` inside the vault, which the
  walk and the watcher exclude by that one root whatever key's home sits beneath it.
  Either way an unpublished write is never a file the watcher reports on, and the
  exclusion is what carries that in the fallback placement rather than the location.
  `norn-config` stages a sibling temporary in the config directory and sweeps a dead
  writer's residue under the same lock that guards the write.
- **What a failure is called.** `Refusal` and `ConfigError` are separate closed
  vocabularies over separate subjects: vault documents a plan was composed against, and
  machine-local state one writer owns. A refusal never reports a published replacement; a
  config error distinguishes a write that did not happen from one whose rename landed and
  whose durability was not confirmed.
- **Fault injection.** `norn-fs` threads a fault seam through its write stages and a
  sibling one through its watcher's boundaries, because the crash windows and platform
  failures they claim cannot be produced on a temporary directory. `norn-config` carries
  no such seam.

What must stay aligned is the discipline, and a change to either spelling is judged
against it:

- **A link at a name is refused, never followed.** On the lock-file open a symlink
  planted at the lock name is refused rather than followed to a file nothing else guards,
  and the same discipline binds the anchored read seam — every document and schema
  `norn-fs` reads for content: the read is anchored at a directory and reaches the name
  below it one component at a time, with `O_NOFOLLOW` on each, so a link anywhere in the
  path ends the read instead of redirecting it. The anchor is the boundary rather than a
  name inside it, so it alone is resolved exactly as spelled. Every mutation is anchored
  the same way: staging and publication each descend from the vault root one folder at a
  time with `O_NOFOLLOW`, a linked folder refuses, and the check, the rename, the unlink
  and a create's `mkdirat` all act through the folder handle the descent reached. The one
  exception is a schema write to a `schema_source` outside the vault
  ([ADR 0034](decisions/0034-a-schema-write-lands-where-the-registration-reads-the-schema.md)):
  it is anchored at the source's folder, opened as spelled, and that folder's identity is
  read when the write is staged rather than carried from planning; publication holds the
  write to it as it holds every other target to the root's, and the descent below it is
  the same. What
  that cannot close is stated rather than claimed away: a folder another writer moves
  after the descent receives the publication at its new place, inside the vault and
  through no link, and the watcher reports where the document landed. The one descent is
  shared: the read seam's open and every mutation reach names through the same
  per-component walk, and a `.` component is skipped as naming the folder the walk stands
  in. A shadow home that falls back under the vault root is reached the same way, from the
  root's handle, so a `.norn` swapped for a link does not carry a shadow out of the vault.
  What an operator sees: a vault whose `.norn` or
  `.norn/schema.yaml` is a symlink does not attach, a configured `schema_source` that
  names a symlink does not either, and the refusal names the component that stopped the
  read.
  A `schema_source` names a file of its own; the registry refuses a shared one (see `norn-host`).
- **The handle-versus-name identity recheck.** An advisory lock follows the file, so
  after it is taken the handle's `(device, inode)` is compared against what the name
  resolves to now; a mismatch drops the handle and takes the lock again, bounded by a
  retry count whose exhaustion is reported rather than looped on. **A stat that fails for
  any reason other than absence is that machine failure, reported as itself** — never a
  spent retry, and never an answer of "this name means a different file". That holds
  wherever the comparison is made, including `norn-fs`'s post-acquisition health check on
  a maintainership it already holds.
- **The publish order:** create the staged file exclusively, write, fsync the file, rename
  onto the destination, fsync the parent directory. The rename is the atom every reader
  is protected by, and the parent's fsync is what makes it survive a power cut. `norn-fs`
  splits the order at the rename: everything before it is staging, done for every target
  of a plan before any publishes, and publication checks the root and the target again,
  makes a create's missing folders, and confirms the shadow — by identity and hash — as
  the last step before its rename. The shadow then carries the same one-call residual the
  target does: a foreign replacement of the shadow between its confirmation and the rename
  is what gets published, and nothing re-checks it after, since only a sweep or a sync
  client reaches the home. A create is not shorter — its content is staged like a
  replacement's and published by a rename that never replaces a name (`renameat2`
  `RENAME_NOREPLACE` on Linux, `renameatx_np` `RENAME_EXCL` on macOS; a filesystem without
  one refuses the create, with no fallback), after any missing folder is made; a removal
  is an unlink through the folder handle, and a respell a rename between two spellings of
  one entry. On macOS every sync is `F_FULLFSYNC`.

The one place the two deliberately part on that last point is **what a failed parent
fsync is told to the caller**. Both hold the same stance — the rename landed, every
reader sees the change, and this is never reported as a write that did not happen — and
they surface it differently. `norn-config` names it as its own outcome, because a
machine-local file has one writer and a caller that reads it back. `norn-fs` reports it on
the success side: a publication carries a typed durability — synced, or not synced with the
error — covering every folder sync it made, a respell's two steps included. A create,
published or found landed, syncs every folder from the vault root down to its own, and so
does confirming a create's or a respell's landing on a re-send: a crashed first attempt can
leave folders it made unsynced, and the re-send is what makes them durable. A respell whose
rename fails after its content landed answers interrupted rather than refused. The kernel holds no policy over it; the applier does, because a plan whose
later target draws on an earlier one's content must not replace or remove the source until
the earlier target has durably landed, so an unsynced landing stops its publication.

### Enforcement posture

Three postures are in play, and which one carries a given invariant changes as the lint set
grows:

- **The dependency graph is gated.** The architecture gate asserts exact equality against
  the allowlist, so an edge that would let a violation compile cannot be added silently.
- **Symbol-level rules escalate to lints**, adopted one at a time as each invariant becomes
  real.
- **Invariants no rule can yet express are review-held** until one can. That is a real gap,
  not a formality — a review-held invariant rots quietly.

**This document carries no authoritative per-invariant ledger.** Where an invariant's own
statement names what carries it — absent edges in 1, 12 and 13, the SQLite lint in 2, the
filesystem table in 8, the named symbol lint in 11 — that statement stands and is
load-bearing. What does not exist here is the complete mapping: **the authoritative mapping
is the harness's code, not this document.** Enforcement mechanics become true by being
executable, and a prose ledger of them here would be a second, unexecuted spelling of that
ruleset — drifting from the code the moment either moved. See [ADR
0003](decisions/0003-boundary-enforcement-harness.md).

---

## Part III — Runtime

This part describes the target shape of the serving runtime, as Part II describes the whole
target shape of the crate map. What runs today is the `norn-host` library: the registry and
its serving set, lazy attach, the per-vault lifecycle and its jobs, and the read-only reader
handles and request builders behind them, beside the `norn-config`, `norn-wire`, `norn-store`
and `norn-fs` they stand on, and the start of the host process: `norn serve` reads the serving
settings, takes the channel lock, mints the bearer token where the file holds none, reads the
registry, constructs the host, binds the channel's resolved loopback endpoint and logs
`listening`; it answers the hello, admits every other request by the bearer middleware —
failing closed while a changed token file does not read — and serves every wire verb over
`POST /v1/wire/{verb}` ([The wire route, v1](#the-wire-route-v1)) and MCP at `POST /mcp`
([The MCP route](#the-mcp-route)), the counters route aside under its feature. A start that finds the channel lock held waits for it, dialing the
endpoint, and takes over a verified auto-launched host by its drain request ([The start,
the takeover and the launch race](#the-start-the-takeover-and-the-launch-race)); the host's
two lifetimes hold — an explicit host never exits on its own, and an auto-launched host
exits after `auto_exit_after` idle — and every stop, a signal included, is one bounded drain
([Stopping](#stopping)). The takeover dial's hello is called by the held-lock wait;
`norn-client` uses its own hello dialer for every connection a host-bound command opens,
and launches the auto-launched host itself. The stdio MCP bridge, `norn mcp`, dials through
that same client path ([The stdio MCP bridge](#the-stdio-mcp-bridge)).

### CLI entry and document reads

The composition root blocks the host's stop signals before parsing. One Loom grammar
accepts applicable global options on either side of the command. Routing installs no
process signal handlers. A `serve` action hands the parsed arguments to the composition
root, which starts the host after the CLI runtime has returned. The host keeps its
signal mask and inherited SIGHUP behavior. Client work restores the inherited mask
before starting workers. Help and usage errors require no host or vault.

Host-bound commands share a client in `norn-client`. It reads the settings and token,
dials and verifies the hello within one second, then sends typed wire requests on
that verified connection. No bearer crosses before verification. How it finds, starts and
waits on the host is [Connecting, launching and waiting](#connecting-launching-and-waiting).

`norn --vault NAME count --by status` sends one typed `CountParams` to the existing
host over its verified connection, as `find`, `get`, `describe` and `validate` send
their own params. The CLI selects the registration by name without scanning the registry or
reading vault files. A Ready host dispatches once. A single invocation returns one
page and never drains the next. The human view distinguishes an absent value from
literal text and reports continuations without summing overlapping groups; `count`
without `--by` answers the match total as one ungrouped tally. `get` answers a
structured record, the section or block its target's anchor names, or one bounded
page of one nested collection, and labels a body or collection cut to fit the row
with its full size. It is not a Markdown export. `validate` answers one page of
findings, or with `--summary` one unpaged tally per kind and severity, narrowed by the
shared filters and by `--kind`, `--severity` and `--rule`. Its exit follows the report's
error verdict over the whole selection, not the page: 4 when the request was fully
honored and errors stand, 3 when a part is unsatisfied even where errors stand, and 0
otherwise. The report is written in full on 3 and 4, and the human view states the
verdict on its own line.

The read grammar in `norn-client`'s `grammar` module is shared option sets that
translate directly to wire types before connecting: filters (`--eq`, `--not-eq`,
`--where`, `--has`, `--missing`, `--before`, `--after`, `--matches`, `--path`,
`--tag`, `--links-to`, `--resolves`, `--has-finding`) to a conjunction of
predicates, `--col` and `--all-cols` to columns, `--sort` and `--desc` to a sort,
`--by` to group keys, and `--limit` and `--cursor` to page bounds. `--col`,
`--sort` and `--by` read a built-in name as the wire spells it (`body`, `path`,
`tag`) and any other word, or `field:NAME`, as a frontmatter field. A cursor is the
opaque string a page printed. The parser also accepts the JSON-quoted cursor
printed by earlier versions of `count`. Each `--where KEY=VALUE` is read once. Repeated
filters form a conjunction. A flat bracketed list becomes one membership
predicate even with a single item. Bare list items are trimmed and double-quoted
strings use JSON string escapes and preserve spaces and commas. An explicitly
quoted whole value becomes equality. `--eq FIELD:VALUE` sends literal equality.
Every value crosses as text, and the host, not a schema fetch, reports an unknown
field as unsatisfied. Malformed syntax, such as an empty list, a missing
`FIELD:VALUE` separator or an unknown finding kind, exits 2 locally. No `--fields`
option exists before or after a command.

After `find`, `count`, `search` or `validate`, Loom offers undeclared long options
to the field filter plugin. It maps `--type note` and `--type=note` to the same
repeatable `--eq type:note`, preserving literal text and order among equalities.
Declared command and global options take precedence. Use `--eq tag:work` for a
field named `tag`. The plugin declines `--fields` and names containing control
characters or the `--eq` separator (use `--where` for a key containing a colon).
Loom checks for a missing value before applying the replacement. Other commands,
including `set` and `repair`, keep their declared options alone.

`search QUERY` takes the filters, `--col`, `--all-cols`, `--limit` and `--cursor`
above, sends one typed `SearchParams` and has no sort. The query is one argument,
carried as written; one that begins with a hyphen follows `--`. Its rung selection
is the wire's `RungSelection`: bare and `--mode hybrid` send the enabled set whole,
`--mode lexical` and `--mode semantic` name the lexical or vector rung exactly, and
`--no-lexical` and `--no-vector` subtract from the enabled set. A preset beside a
subtraction has no wire spelling, so it exits 2 before dispatch even where the two
agree, as does a subtraction of both retrieval rungs. A valid selection the vault
cannot answer, such as `--mode semantic` on a host that composes no engine, is the
host's typed refusal. `--min-score` floors the scale of the ladder that answers.
`--explain` sets the request's `explain` field, the field MCP callers set; the host
explains each returned hit from the ranking that ordered it, the client
reconstructs nothing, and without the option the request and answer keep their
earlier bytes. The human view adds the ladder that ranked the page and, with
`--explain`, an explanation column.

A vault-scoped command without `--vault` sends `vault_resolve` for its working
directory, or for `-C DIR`, on the same connection, then its own request. The client
sends the absolute directory as the process sees it. The host judges containment on
canonical paths and answers the most specific registered root. Selection by directory
costs one extra dispatch without a client registry scan or extra configuration read.

The client sends the registration returned by that lookup as a precondition on
the operation. The same selection survives host readiness retries, verified
redials and status probes. A probe for a different registration cannot extend
a wait or authorize a retry. Explicit names continue to select whichever
registration serves the name at admission. The host checks the precondition
again on every dispatch, including a retry after warming. A missing name
returns `host/unknown-vault`. A name now serving a different registration
returns `host/registration-changed` (conflict, exit 22) without acting on it.

Outside every registered root, a vault-scoped command exits 21 with the directory,
the suggested name and setup guidance. It never registers a directory implicitly.
`vault resolve` itself reports that absence as a successful answer. A refused
resolution, such as `vault/ambiguous-root`, and an unreachable host keep
their own exits and are never reported as an unregistered directory.
A directory that is, or lies by spelling under, the recorded root of a
registration whose root the host cannot stat (missing, removed, or beneath a
directory it may not search) is
refused `vault/root-unavailable` naming that registration and root, with no
suggested name and no setup guidance; its class is `Operator`. The recorded
spelling is compared with the directory's canonical spelling, and with the
spelling its dangling links lead to, by whole path
components, and a readable root more specific than the unreadable one still
answers. A directory no recorded root reaches is still absent.

`vault register`, `unregister`, `list`, `set`, `resolve`, `status` and `reload`
each send their one wire verb. `vault migrate` sends `vault_migrate` once for
a preview or direct apply. Interactive confirmation sends the same verb again
with the previewed plan as `expected`.

`vault status` without `--vault` is the registry
roll-up and never resolves the directory. `vault unregister` discards derived state
unless given `--keep-state`. `vault reload` activates without a prompt and takes no
`--yes`. Passing `--dry-run` sends `dry_run = true` and activates nothing. A
`host/already-served` refusal keeps its envelope. The human view explains how to
use the suggested name for an unregistered directory, and offers no alternative
when the refusal carries none because the request's root is already reached under a recorded name, this one's own or another's, since any other name would be refused as `host/duplicate-root`. A registration whose root any recorded name reaches, served or recorded only in the registry file, is refused before anything is written: as `host/already-served` without a suggestion when the name is taken, otherwise as `host/duplicate-root`. Suggested commands preserve
explicit `--config` and `--port` options. When a path cannot be rendered faithfully,
the client omits the copyable command.

JSON preserves the complete wire answer. JSON Lines emits each page row as
`{"type":"row","row":…}`, then one `{"type":"meta","meta":…}` containing the answer
with only the page's row array removed, even for an empty page. A `get` record,
section or block, and a `validate` summary, is one line. Unsatisfied requests still
produce an answer on stdout and exit 3, and a fully honored `validate` whose selection
holds errors produces its report and exits 4. In either machine format, failures write
one JSON line to stderr. A host refusal carries `error` and `class`, matching MCP
structured content. Local errors use Loom's diagnostic format.

A complete count exits 0, including zero matches. Local runtime or output failure
exits 1. Invalid requests exit 2 whether detected locally or by the host. The
remaining fault classes map to exits 20 through 26 in order — unauthorized,
missing, conflict, too large, unavailable, operator action needed and defect.
Write outcomes take priority over the class, judged by the request rather than the
verb: `vault/plan-interrupted` exits 6, `host/apply-outcome-unknown` exits 7, and
`serve/outcome-unknown`, a lost connection, the stall interval or the `--timeout`
passing while a request is in flight exits 7 for a request that may change
registrations, tokens, control state or documents — a registration change, a token
change, a version transition's preparation (`serve --prepare`), an activating reload or
applying a plan — and 24 for a read, a preview or a
dry-run reload.
`host/apply-not-run` follows the fault class of its cause.
Every exit 7 error of a submitted resolved plan carries that exact plan at
`error.detail.plan` in the JSON and JSON Lines forms, so a pipeline that piped
the plan in keeps a copy. `host/apply-outcome-unknown` already holds it there.
For a local unknown outcome, Loom's error fields stay and `detail.plan` is added.
For `serve/outcome-unknown` answered to a resolved plan, the client adds `plan` to
the envelope's `detail`, so that printed error is a superset of the host's refusal;
the class stays. A failure before a plan exists and a submission of raw operations
add no `detail`, and the client never resubmits a plan.
A request that never reached a host that
could run it is 24 whatever it would have done. Host lifecycle and signal exits are
separate.

### CLI aliases

An alias is a TOML array of strings under `[client.aliases]` in the channel's
`config.toml`, one element per argument. Its first element names a command or
another alias. Expansion never invokes a shell.

```toml
[client.aliases]
tasks = ["find", "--eq", "type:task", "--eq", "project:$1"]
```

`norn tasks "Release notes" --limit 5` runs `find --eq type:task --eq "project:Release notes" --limit 5`.

- **Positions.** `$1` to `$9` inside an element take the arguments immediately after
  the alias, word for word, whatever they look like. The highest position an alias
  uses is how many it consumes. Every lower position must appear, and a position may
  repeat. `$$` writes a literal `$`, and any other `$` is itself. Substitution is one
  pass over the definition and never reads the inserted text, so a value keeps its
  spaces and its own `$`. The arguments after the consumed ones follow the alias's
  elements in their typed order.
- **Chains.** An alias may name another alias, which expands against the arguments
  the first one produced, by the same rules. A chain that returns to an alias it
  passed is reported with the chain in order. Expansion allows at most 32
  aliases per invocation and 4 MiB of argument bytes per step.
- **Built-ins win.** A built-in command skips alias lookup. A malformed alias
  entry affects only expansions that reach it.
- **Host settings.** The client always looks up aliases in its channel.
  `--config PATH` selects host settings in either position. Switching that
  path cannot change an alias's definition or supply approval.
- **The same invocation.** The expanded words go through the one Loom grammar and
  the command's own validation as if typed. `--yes` in a definition is the typed
  flag. **Such an alias applies a plan without prompting.** Neither the alias nor
  an output format grants approval otherwise, and `--dry-run` beside an alias's
  `--yes` is the usage error the typed pair is.
- **Local failures.** A missing argument, a gap in the positions, a definition that
  is not an array of strings or does not start with a command or alias name, a loop
  and exceeding either limit each exit 2 before any host is contacted.
  When the alias table is valid or absent, a word with no matching alias
  gets Loom's usual unknown-command diagnostic. A malformed table gives
  every unknown root word the table diagnostic (exit 2). If the channel
  settings file cannot be read or parsed, lookup reports that failure
  instead (exit 1).

For an unknown command or a failed expansion, Loom reads `--format` on either
side of the command word up to the first `--`. Both `json` and `jsonl` write
one JSON line to stderr. An invalid format leaves the original failure in
text. A routed command reports an invalid format as a usage error.

Loom hands the unknown root word and its original arguments to the alias middleware.
If it names an alias, the middleware expands the whole chain. The same
application then parses the result with the original leading options.
Only this final run dispatches.

### CLI doctor

`doctor` reports on the installation and the registry. For the installation, the
client checks the channel's config directory and token file through `norn-config`'s
read-only presence checks, and the auto-launched host's log through its read-only
inspection, which answers whether a launch could open or create the log. It creates
none of the three, and dials the endpoint the settings
resolve, `--config` and `--port` included. The registry half is the routed
`doctor_registry` request ([The crates](#the-crates), `norn-host`), sent once on that verified
connection. Its JSON is the host's report exactly as native and MCP callers read it.

`doctor` always uses the connect-only policy. A refused connect, a token file with no
token, a draining host and a mismatched build are each reported, never answered with a
launch, a drain or a wait. With no token and something already listening at the endpoint,
the token file line does not say a host would write the first token. `doctor` changes no registration, token or vault, and it refuses
`--vault` (exit 2). With no verified host, the installation half still answers, the
endpoint carries the reason no host was reached, and the registry half is
`{"state":"unavailable","reason":…}`. Unreadable settings leave the endpoint
`unresolved`. A lost reply leaves the endpoint `verified` and the registry
`unavailable` with the reason. A host refusal of the registry request keeps its
envelope and class beside the reason.

The JSON answer is `{"installation":{"config_directory":…,"token_file":…,"host_log":…,"endpoint":…},
"registry":…}`, each check tagged by `state`, and JSON Lines writes it as one line. The
exit follows the registry result. It is 0 for a complete report, whatever problems it
names, and 24 when the registry is unavailable, with the whole report on stdout.
A host refusal takes the exit code for its class.
Model installation and weight checks belong with the real-model runtime, so a build that
requires no weights diagnoses none.

### CLI plan approval and recovery

`new`, `set`, `edit`, `move`, `delete` and `rewrite-wikilink` send their native
typed requests through one plan flow. Each accepts the same author conditions
and schema override. Selection by directory carries the full registration
returned by the host into planning and confirmation. Selection by name
keeps the named address. The host alone expands targets, resolves links,
checks conditions and executes the plan.

`new` sends a `NewSubject` for one path with full text, a creation rule with
its variables, or the inbox. Rules and inbox captures take optional fields
and body text. One repeated field option preserves the authored order,
with `--set-json` supporting mixed value types. Planning fixes the concrete
path, defaults and template values. `edit` sends one `DocumentEdit` or an
ordered list from repeated `--edit` JSON objects. Mixing edit options is
a local usage error. Both commands take literal `--content` or explicit
`--stdin`. Only the latter reads Loom's input stream. Invalid UTF-8 is a
usage error and an omitted body remains distinct from empty text.

`move` uses the wire's `MoveSubject` to distinguish document and folder
moves. `delete` defaults to refusing backlinks and accepts one of
`--rewrite-to` and `--allow-broken-links`. The redirect target and both
ends of `rewrite-wikilink` name whole documents. The human preview shows
each expanded operation, each link rewrite by holder, syntax and address,
and the host's forecast of skipped or affected links and files left behind.

`set` sends `SetParams` with one document path or a nonempty conjunction of
the shared filters. The host expands the conjunction and composes the changes.
Loom preserves order within a repeated option. Mixing change options for one
field exits 2 before dispatch, so grouping options cannot reorder that field's
changes. An authored plan can express mixed operations in a specified order.

`repair` sends one `RepairParams` through the same approval flow. It shares
the finding filters with `validate` and accepts a confidence threshold and
one batch's bounds. The host supplies every condition. Neither author
conditions nor force are CLI options for repair. A preview and a landing
retain the resolved plan's citations, confidence, skipped findings, planning
conditions, advisory state and continuation. Approval sends that resolved
plan to `apply` without selecting findings again.

`init` sends `InitParams` for a registered vault, selected by `--vault` or by
resolving the working directory. `already_set_up` and `schema_elsewhere` need
no approval. A `scaffolded` preview shares the document commands' approval
flow, and confirmation sends the same verb again with the previewed plan as
`expected`, so the host lands that starter or refuses.

When resolution finds no registration, the client checks that the working
directory exists before offering setup. A dry run or an unflagged run without
interaction returns a `setup_preview` (exit 0). It includes the directory,
the host's suggestion, the name to use, the schema marked `not_evaluated`
and the command to proceed. Nothing is registered. With `--yes`, the client
registers under the explicit `--name` or the host's current suggestion.
Interactive setup confirms an explicit name with a default of No. Otherwise
the operator types a name, checked locally with the `VaultName` grammar.
An empty answer declines (exit 5). Only a name typed at the prompt is
offered again after a conflict. An explicit name is never replaced.

The client submits `init` with the resolved registration it just made.
`set_up` carries the `register` and `init` reports. If the second request
fails, `registered` keeps the registration on stdout. A host refusal adds
`init_refused`. A definite refusal can supply a retry command that retains
an explicit `--yes`. If the host reports a changed or missing registration,
the original registration report remains a record of the completed step.
The CLI omits the named retry and directs the operator to resolve the
original directory again. A lost reply leaves the failure diagnostic on stderr
and calls for inspection before retrying. Init is never resent automatically.
Human previews and completed setups suggest turning the schema's commented
hints into declarations. A declined registration or incomplete setup ends
with the decline or recovery guidance instead.

`vault migrate` sends `MigrateParams`. An `already_current` report needs no
approval. A `migrated` report carries a nested `ApplyReport` that shares
the document commands' preview, default-No prompt and recovery handling.
Approval sends the preview's resolved plan as `expected` to the migration
verb, preserving the host's control-file checks and reload. On activation
refusal the CLI keeps the landing and `reload_refused` together on stdout
and exits with the refusal's class. A manual recovery through `apply`
requires a separate `vault reload`.

`apply` reads one `PlanDocument` from a caller-supplied JSON file or piped
stdin (`-`). The client resolves relative plan paths against `-C DIR` when
given, otherwise against the process directory. This file lookup is
independent of vault discovery.
The plan carries its own vault address and an explicit `--vault` must agree with
the name. The client sends `ApplyParams` with that address intact, including
any registration precondition. All plan commands use the request's vault for
progress checks.

These commands share one approval policy. `--yes` sends a single applying
request and `--dry-run` sends a preview. The two together exit 2 locally.
With neither, the first request previews. Loom allows a question only with
terminal stdin and stderr, outside CI and without `--no-input`. A preview
that needs no question goes to stdout. A successful preview's forecast
includes `landed` when the host observed targets at their after-states,
in transition order. This comes from the applier's existing check. The
resolved plan still carries every transition. When all targets have landed
and no folder changes remain, there is nothing to approve.

An interactive preview and the default-No question go to stderr. The final
report goes to stdout, including the preview on decline (exit 5). Approval
submits only the resolved plan returned by that preview. A closed idle
connection is replaced through verified dialing before this first submission.
Neither a restart nor a changed match set causes a new directory lookup or
another expansion. Drift can yield a fresh plan in a refusal, which the CLI
never submits on its own.

JSON and JSON Lines carry the complete report or the typed refusal with its
class. Reusable documents retain the order of authored maps and the distinction
between integer and floating-point values. The machine-format interactive
preview preserves a copy on stderr even if the subsequent write loses its
reply. The human view prints a recovery document when the host supplies one
or an approved submission loses its answer. An interrupted publication
identifies landed paths and its cause. A lost reply can leave publication
running. The client never retries an uncertain write or launches a replacement
for it. Even the exact plan could undo an intervening revert, so recovery
is a separate caller decision under [ADR 0037](decisions/0037-a-plan-refuses-exactly-the-violations-it-introduces.md).

### Connecting, launching and waiting

**Who may launch (Q35).** A client command naming its endpoint with `--config PATH` or
`--port N`, in either global position, connects only. When nothing answers there it exits
24 with the shell-safe start command for that endpoint, `norn --config PATH --port N
serve` with only the options supplied; a path a terminal would not show faithfully gets no
copyable command. When its token file holds no token, it first makes one bare connect to
the endpoint, bounded like a dial, and closes it without sending a byte. A refused connect
is absence and keeps the start command. An accepted or unfinished one means something
holds the port that this installation cannot verify. The client reports that, without the
start command: if another installation's host listens there, run the command as that
installation, with its user and config directory, since `--config` names the settings file
and not the token file; otherwise use another `--port`. The connect verifies nothing, claims nothing
about the listener and leads to no bearer.
[`doctor`](#cli-doctor) always connects only, even without
either option. It reports an unavailable host without starting one. Other
client commands without either option dial the channel's endpoint and, where
the connection is refused or the token file holds no token yet, launch this same
executable as `norn serve --auto-launched`: a separate process in its own process group,
working in `/`, with null stdin, stdout and stderr. The client marks extra inherited
descriptors close-on-exec before starting workers. A launched host keeps no caller
streams open. A refused or reset connect and the absence of a token permit launch. A listener that answers and fails the hello is a
verification failure with its own message and never launches anything. Help never
connects.

**Every dial is verified (ADR 0054).** The first dial, every re-dial and every progress
check opens its own connection and runs its own hello within one second, never past the
`--timeout`. After a launch the client dials every 50 ms until a verified host of its build
answers, within one launch bound of 91 s from the first launch — the channel's 80 s
held-lock cap, its 10 s start bound and a final dial — which a lost race never renews. A
launched start that exits 10 lost a race to another host. Exit 0 means the host
stopped normally. In either case the client dials again and only launches if nothing
answers, up to four launches per invocation. Exit 11 (a held channel with nothing
verified) and all remaining exits report a failed launch and name the private log.
A verified host that is draining is waited out for up to
the 40 s release bound, then replaced by a launch. A verified auto-launched host of another
build is asked to drain once over the authenticated control route and replaced the same
way; an explicit host is never displaced, and a mismatch with one says to restart it. A
connect-only command reports a draining or mismatched host at once.

**What is sent again (Q25).** A request is sent once, unless its answer is explicit evidence
it did not run. `serve/draining` — an idle exit racing the request — sends it to the next
host after the dial above. A `host/entry-not-ready` refusal whose reading is `Warming`
allows a retry on the same connection only after the requested vault shows progress.
If the refusal arrives before the client can establish progress, it can supply the first
sample. The client takes the next scheduled status reading within the original deadlines
and retries only if that run advanced or the vault reached `Ready`. A lost connection, a
malformed answer, the stall interval or the `--timeout` passing while the request is in
flight is an unknown outcome, never retried.

**Waiting on progress (Q24, Q34).** A pending request is given up after 60 s without
measurable progress of its own vault. Two seconds into it the client checks `vault_status`
for that vault on a second verified connection, then once a second, one check at a time,
and the request's answer never waits for a check; a fast answer costs none. Only a reading
that advances over the highest one held (`NotReady::advances_over`) — a later step, or more
units in the same step of the same run — restarts the interval. The first reading, and the
first of a restarted run, set the mark later readings are compared with; a repeated
reading, a changed estimate, an older reading arriving late, a teardown phase and another
vault's progress count for nothing. Human output shows the first warming sample
and subsequent advances on stderr. Machine formats omit progress text. Healing an
existing store counts as much as a build from zero. An explicit `--timeout` is one hard deadline over the whole interaction —
settings aside, every dial, the launch, the checks and permitted sends again — and time
spent awaiting a person's reply is excluded from it once a command asks one. A message at
either limit says what the client last knew of the vault rather than that the host hung.

**Local warnings beside a machine report.** A recoverable settings
warning, or a host log a launch could not open, is shown at once in the human view. JSON
and JSON Lines hold it until the command has written its report, then write one
`{"type":"warning","warning":{"source":…,…}}` line each on stderr: stdout stays exactly the
host's report and a failure stays one stderr line.

**Dialing counts.** A build with the `counters` feature appends one JSON line of the
invocation's own counts to the file `NORN_CLIENT_COUNTERS` names: connection attempts and
verified hellos, the clock from the first dial to the first verified hello, dispatches,
sends again, request and answer bytes, launches, and the progress checks with their own
attempts and hellos. `scripts/performance/cli_connect.py` pairs them with the host's
counters route around a real `count --by status` on a Ready host.

### Prepared MCP tools

The wire vocabulary owns each verb's exhaustive `VerbEffect`, mode requirement,
one-sentence summary, and params schema. Read effects agree with the wire route's
read lane; previews remain on the mutation lane while advertising read-only effects.

`norn-mcp::ToolList::derive(served)` walks `Verb::ALL` in order, excluding verbs
the wire route does not serve. **The token commands and transition preparation are the
named exceptions to the served-verb rule:** `token_add`, `token_list`, `token_revoke` and
`transition_prepare` are served on the native wire route and never derived as tools
(`norn_mcp::NATIVE_ONLY`), whatever set `derive` is handed, so that credential management
is not offered to every MCP client as a tool, and preparing a version change stays with the
build that is to be installed ([Version transitions and first use](#version-transitions-and-first-use)). They are absent from `tools/list`
in both revisions, and a `tools/call` naming one resolves no tool and is answered as an
unknown tool, `-32602` at 200, before anything is dispatched; a stdio bridge that
forwards to this endpoint inherits both. This is not an access rule: every stored
bearer is equal on the native route, so a client that holds one can send these four
requests there. The exception is these four names, not a
rule about administrative verbs: the registry verbs keep their tools, and native-route
permissions are unchanged. Each mode verb is followed immediately by its
`_preview` tool. The base tool fixes apply mode; the preview fixes preview mode.
The groups are `read`, `write` and `admin`, carried as a one-element list at
`_meta["modgud/groups"]`. Every tool sets `openWorldHint: false` and omits
`idempotentHint`. Read tools omit `destructiveHint`; other tools state it from
the verb's effect. Previews advertise read hints.

Input schemas remove mode from properties and required, strip the root
`$schema`, retain `$defs` and references, and require an object root.
Root `oneOf`, `anyOf`, `allOf` and `not` are removed only after checking
that they assert presence or constant values over properties already at the
root. Any alternative shape fails preparation. Properties, required and
additionalProperties otherwise remain intact. The description states the
removed constraint; the native params reader still enforces it.
Tools carry no title, icons or output schema.

After host construction and before listening, the server derives the list once
and calls `prepare` with the hello's build identity. Serving state retains the
two encoded result bodies and a name table of each tool's verb and mode, which
a call resolves by; it keeps no schema value. `norn-serve` counts each call it
makes to `ToolList::derive`, and serves that count as
`mcp.tool_list_derivations`, which reads 1 for the life of the process. The
2025-11-25 body holds tools; the 2026-07-28 body also holds
`resultType: "complete"`, `ttlMs: 300000`, `cacheScope: "public"` and the
server identity in `_meta["io.modelcontextprotocol/serverInfo"]`. No transport
or async code enters `norn-mcp`.

### The MCP route

`POST /mcp` serves MCP 2025-11-25 and 2026-07-28 over Streamable HTTP, behind the
bearer, with no session in either revision: no answer carries `Mcp-Session-Id`, no
session table is kept, and no server-initiated message is sent. Every answer is plain
JSON; nothing is streamed. `norn-mcp` makes every MCP decision as pure functions over
the header strings and the body; `norn-serve` routes, admits, dispatches and writes the
status and bytes `norn-mcp` composed.

**Before the body**, in order: the bearer's 401; any method but `POST` is 405 with
`Allow: POST` and no body; a request carrying `Origin` is 403 with no body (no browser
client is served); the drain refusal, 503 `serve/draining`; a declared body over 256 MiB,
413; and admission, 503 `serve/busy` past 64 in flight. A `/mcp` request takes its
in-flight slot before its body is read, as a wire request does, and `/mcp`'s 503s carry
`Retry-After: 1`. The body bound and the body-arrival bound are the wire route's.

**The message.** The envelope is read as raw fields, and `params` as another plain
struct whose `arguments` stay the bytes they arrived as; no tree of a call's arguments
is built. A body that is not JSON is `-32700`; a batch, a `jsonrpc` other than `"2.0"`,
a missing `method`, an `id` that is not a string or an integer, or a `params` or
`params._meta` that is not an object or names a field twice is `-32600`; both are
status 400, and an `id` that could not be read is omitted, never `null`. A message with
no `id` is a notification: 202, no body, never refused for a header. Each message is classified on its own:

- **2026-07-28** is a request carrying `io.modelcontextprotocol/protocolVersion` in
  `params._meta`, or an `MCP-Protocol-Version` header naming a version outside the legacy
  set (2025-11-25 and earlier). A missing `_meta` protocol version or client capabilities
  is `-32602`; a `_meta` version other than 2026-07-28 is `-32022` with the supported
  versions; an `MCP-Protocol-Version`, `Mcp-Method` or, for `tools/call`, `Mcp-Name`
  (base64 form decoded) that is missing or differs from the body is `-32020`; each is
  status 400.
- **2025-era** is any other request. `initialize` always negotiates 2025-11-25. Every
  other request carries `MCP-Protocol-Version: 2025-11-25`: another legacy version is
  `-32600` and no header is `-32020`, both status 400.

**The methods answered from constants** touch no host, no pool and no vault, and give
their in-flight slot back at once: `initialize` and `ping` (2025-era), `server/discover`
(2026-07-28; `ttlMs: 300000`, `cacheScope: "public"`) and `tools/list` (both, one page;
a `cursor` is `-32602`). Every 2026-07-28 result carries `resultType: "complete"` and
the server identity in `_meta`. An unknown tool, non-object `arguments` and a `cursor`
are `-32602` at 200; an unknown method is `-32601`, 200 under 2025-11-25 and 404 under
2026-07-28, where `initialize` and `ping` are unknown.

**A `tools/call`** resolves its tool's verb and mode from the name table. The wire
route's lane table governs both routes. The host prepares tools only for verbs with
a lane, minus the native-only verbs (the token commands and `transition_prepare`), and dispatch requires that lane. For a mode tool, `norn-mcp` checks the raw
arguments for a caller-supplied `mode` and composes the refusal before the request
takes a claim. The route reads the mutation vault and the drain-bound class with the
tool's mode standing in for `mode`. At the drain bound, `init_preview` and
`vault_migrate_preview` close with the process and `vault_reload` follows its own
`dry_run`. Arguments the route cannot read produce an `isError` `serve/bad-request`
result composed by `norn-mcp`. The call enters the wire route's claim, pools, vault
turn and readiness retry with the same `ready_wait` deadline. On the pool thread a
per-request dispatcher splices the checked tool mode into the argument bytes and
composes the outcome through `norn-mcp`. A report becomes `structuredContent` verbatim,
with the same bytes escaped once as a text block. The report's length adds to
`serve.report_bytes`. A wire failure becomes an `isError` result whose
`structuredContent` is `{"error": <envelope>, "class": <fault class>}`. A `Warming`
refusal, a stopped worker and a body the route table could not parse pass through
uncomposed, so the readiness retry and the stop trigger see them as on the wire route.
`norn-mcp` gives each tool outcome status 200. Wire codes appear in tool results.
Under the `counters` feature, a call that enters the wire run carries
`x-norn-host-time-us` over the wire route's interval and `x-norn-mcp-translate-us`
for the mode check, splice and composition around it. `mcp.translate_us` accumulates the latter.
`mcp.messages` counts messages read, and `mcp.calls` counts calls that resolved to a
served tool. A refusal before the claim still counts toward `mcp.calls`.

### The stdio MCP bridge

`norn mcp` serves an MCP client that starts its servers as commands. It reads one JSON-RPC
message per line on stdin, POSTs each to the channel host's `/mcp`, and writes the answer
as one line on stdout. It is a framing bridge in `norn-client`, not a second MCP server:

- **The host owns every answer.** The bridge declares no tool, reads no call's arguments
  and renders nothing, and it has no edge to `norn-mcp`. It peeks at each message only for
  what an HTTP MCP client sends as headers: a 2026-07-28 message's `_meta` protocol
  version, its method and a tool call's name (`Mcp-Name` in the base64 form when the name
  is not plain visible ASCII), or, for a 2025-era message, the revision the last
  successful `initialize` answer negotiated. A message that does not peek is forwarded
  bare. So malformed input, an unknown method and the native-only verbs are
  answered by the route's own protocol errors, and a frame's answer is the message `/mcp`
  gives for the same bytes. A host answer is written byte for byte, except that a line
  break between JSON tokens becomes a space.
- **Verified dialing, shared and nothing else.** The first connection and every one opened
  again come from the dialing every host-bound command uses (`Client::open`): the hello
  before the bearer, Q35's connect-only rule for `--config` and `--port`, launch
  elsewhere, and a failed verification that is never taken for absence. Each reconnect
  builds a fresh dialing state, so a long-lived bridge keeps the per-invocation launch
  bounds per connection.
- **One message at a time, and none sent twice.** Messages are forwarded in order on one
  connection. A connection that closed while idle is replaced before a message is sent.
  Once a message is sent, a lost connection or a missing answer is answered with a
  `-32603` error frame whose `data` is `{"error": <serve/outcome-unknown envelope>,
  "class": …}`, the connection is dropped, and the next message dials afresh. A message
  that could not be sent is a `-32603` frame without `data`. A host refusal that is not a
  JSON-RPC message (a 401, 413 or 503 envelope) is a `-32603` frame whose `data` holds that
  envelope and its class, the shape of a failed tool call's `structuredContent`. After a
  401 the connection is dropped as well, so the next message dials afresh and presents
  the token as the file then holds it. A host the bridge launched, including one launched
  for a connection that then failed, is reaped at the next message after it has fully
  exited. A
  notification that is not delivered gets no frame; the bridge says so on stderr.
- **Stdout holds frames only.** Diagnostics go to stderr. The first connection is made
  before any frame is read: a host that cannot be reached ends the bridge with the
  client's usual report on stderr and exit 24.
- **Bounded.** A frame is held up to 256 MiB, `/mcp`'s body bound, which the client
  restates. A longer one is discarded as it streams past and answered with `-32600` and
  no id. A forwarded message waits for its answer up to the `--timeout`, or else the 60 s
  stall interval, because the bridge sees no progress of its own; the wait for the next
  frame is never bounded. Stdin is read on a thread of its own, at most two frames ahead
  (one waiting and one read behind it), so a blocked read never holds the runtime. End of input ends the bridge with exit 0 after
  every answer is written; a closed stdout ends it with exit 1.

### Topology

**One host process serves all registered vaults of its channel, and `norn serve` is the
one way it starts** ([ADR 0053](decisions/0053-one-host-per-channel-started-only-by-norn-serve.md)).
A person runs it in a terminal, the service manager runs it, and the CLI launches it when
no host answers; each runs that one command in the foreground of its own process, and
there is no other host entry point. It is a process entry, not a wire request, so it
carries no request scope. Who started it sets its lifetime:

- **An explicit host** — `norn serve` by hand, or the supervised service — never exits on
  its own. It runs until it is stopped.
- **An auto-launched host** — `norn serve` with the auto-launch marker, which the CLI
  passes when it launches one — exits after an idle timeout: no request in flight and none
  arriving on any vault for `auto_exit_after`. It always binds its channel's resolved
  endpoint and never takes `--port`. It closes its listener before it drains, so a
  connection arriving after that meets a refused connect and the CLI launches again.

Same binary, same attach seam — the one described in [the heal ladder](#2-the-heal-ladder).

The host's serving set is seeded from the registry file at startup, and the registration
verbs — `vault register`, `vault unregister` and `vault set` — change both, the file first.
After startup the serving set is authoritative: a hand edit of the file takes effect at the
next start, and an edit writes the registration served, as edited, over it. An unregistration and an edit hold the vault out of service from the moment they find it
idle until they commit or are refused. **A vault is idle to a registration change when only
its own attachment holds it**: no request in flight, no job queued or running, no leg and no
release another leg began. The change takes such a vault out of service in the hold that
finds it idle, so no request attaches it again, schedules the idle detach that `idle_after`
would otherwise schedule, runs it on its own thread outside every lock but the registration
lock, and then makes the change, so a vault read once is unregistered or edited as soon as
its own detach ends rather than an hour later. The change runs the detach itself rather than
sending it to the worker pool, where it would wait behind every other vault's work while the
vault refused its reads, and never under the serving set's lock, which a teardown there would
hold across every leg standing against the entry. An idle detach the reap scheduled and no
worker has begun is withdrawn and replaced by the change's own. One a worker is already
running is waited for, bounded, at five seconds: a detach still running at the bound refuses
the change as held, puts the vault back in service and writes nothing. **The host's own work
that ends by itself is waited out rather than refused**: a watcher poll, bounded by its one
drain; a maintenance leg, bounded by the background turn budget plus one unit; a reconcile
turn, bounded by the facts it took; and a job leg that has published its verdict and given
its claim back, and has only its end left. The host polls every attached vault every few
dozen milliseconds, so a change that refused such work would be refused for nothing its caller
can see. The change waits holding neither the vault's gate nor the serving set's lock, with
the vault still in service and its reads served, and admits it again once that work ends;
work still running at the same five-second bound refuses the change as held by work and leaves
everything as it stood. Background-lane units hold no claim and do not hold the vault. A
request in flight, and a job that does not end by itself — an attach or a from-zero build, a
recovery, a rebuild, a reload or an apply — refuse the change at once as held, in a message
naming which, because ending that work is no registration change's to do. An edit refuses a vault standing on a park, except a version transition's park, which
admits it as one of its remedies ([Version transitions and first use](#version-transitions-and-first-use)), and an
edit that moves the root discards the derived state the old root left, under the vault's
maintainer lock, before the edited registration is served. `vault status` and `doctor`
observe the serving set these verbs change: a vault a change holds is reported held, a vault
an edit served is reported by the entry serving the edit alone, and that entry reports no
delivered engine section and no advisories until its own attach publishes them.

When `vault resolve` finds no matching registration, the host suggests a name
from the directory's last component. A `host/already-served` refusal suggests
an alternative to the requested name, and omits `suggested_name` when a
recorded name, served or recorded only in the registry file, this one's own or
another's, already reaches the requested root, judged by filesystem identity
and not by spelling: a repeat of a registration is answered as the resend it
is, and any other name for that root would be refused as `host/duplicate-root`. Both use the same `VaultName` rule and
return `suggested_name` over the native and MCP routes. Suggestions exclude
the names in the serving set. A conflict found while writing the registry
also excludes every name in that locked file snapshot. A suggestion reserves
nothing. Registration still checks the name before writing.

Every vault operation requires a registration ([ADR
0033](decisions/0033-every-vault-operation-requires-a-registration.md)): only registered
vaults attach, and a directory no registered vault contains is registered by `vault
register` or by `init`, which registers an unregistered directory before setting it up. Lazy attach bounds
file-descriptor and watch usage against a measured budget, not an assumed one.

```mermaid
graph LR
  subgraph callers["Callers"]
    cli["norn CLI"]
    shim["stdio-MCP shim"]
    agents["HTTP MCP clients"]
  end
  cli -- "loopback HTTP: hello, then bearer (wire route)" --> api
  shim -- "loopback HTTP: hello, then bearer (MCP at /mcp)" --> api
  agents -- "loopback HTTP + bearer (MCP at /mcp)" --> api
  subgraph hostp["host process — norn serve: explicit (foreground or service) or auto-launched (idle exit)"]
    api["norn-serve — HTTP · hello · bearer auth · wire route · MCP (norn-mcp)"] --> reg["serving set (seeded from the registry, norn-host)"]
    reg --> v1
    subgraph v1["vault entry (per registered vault, lazy attach)"]
      watcher["watcher (norn-fs facts)"] --> orch["host orchestration — scoped increments (via norn-store)"]
      workers["workers — applier · planners"] --> orch
      orch --> db[("SQLite — FTS5 · findings · field projection · migrations")]
      orch --> sidecar[("semantic sidecar — document_vectors; answers vector-nearest (norn-semantic)")]
      reads["read builders (norn-store)"] --> db
    end
  end
  watcher --- files[("vault files — all access via norn-fs")]
  workers --- files
```

Placement notes:

- The flock primitive lives in `norn-fs`; the host applies it lazily
  per entry, **flock-then-attach**, over the entry's own derived state. A
  contended entry refuses without preventing the process from serving unrelated
  registry entries. The channel-scoped listening socket is `norn-serve`'s
  independent process-level concern; an entry's maintainer lock never gates it.
- The first-run janitor that clears orphaned legacy cache directories is a host startup task
  over machine-local paths. It is not built; nothing sweeps those directories today.
- The endpoint, the token file and the machine settings on both ends of the loopback edges
  come from `norn-config`, and so does the channel lock a host holds.
- **A build has a channel identity, and it is what keeps two installations apart.** The
  channel is fixed at compile time by `norn-config`'s `channel-live` feature and reaches
  everything two ways: the app-directory name, so a development build and a released build
  have two config directories, two data directories, two registries and two token files;
  and the default port, so their hosts listen on two sockets and coexist on one machine. A
  dev build cannot reach live state through a path, because no path it can build names
  one; the port is a default rather than a wall, since an explicit port override may name
  any socket. **The release artifact must be built with `channel-live` enabled** — a
  released binary built without it serves the development tree under the development port,
  which is the failure this separation exists to prevent and the one place it depends on
  the build rather than on the code. The [release driver](release.md) builds with
  `norn/channel-live`, forwarded through `norn-serve` to `norn-config`. It supplies
  `NORN_RELEASE_VERSION`, checks the shipped feature graph, and inspects the executable
  under private channel roots and networking. The local `--version` control prints the
  full commit, target, channel defaults and build identity without dialing a host.
- Auth binds the exact resolved loopback address with a bearer token the host mints at its first start, verified by
  middleware-shaped auth that every norn dialer (the CLI, the stdio-MCP shim, a starting
  host's takeover dial and self-update's takeover) meets only after the hello has verified
  the host; an external MCP client sends a plain bearer with no hello, a declared
  limitation ([below](#the-endpoint-the-bearer-token-and-the-hello)). TLS, multi-user, and remote
  access are explicitly out of scope until a real remote consumer exists.

### The host process

**One host per channel, under the channel lock.** A starting host takes the channel lock
before it binds the port or does any other start-up work, and holds it for its lifetime.
The lock records nothing: it says that a host serves the channel, not where, so a start
learns the rest by dialing its own resolved endpoint and verifying whatever answers by the
hello. Every dialer — the CLI, the stdio-MCP shim, the takeover dial and the self-update
takeover — connects only to a resolved loopback socket address, never to a hostname. A
start decides by what it finds:

- **The lock is free:** the host takes it, binds the port and serves.
- **An auto-launched host holds it, and this start is explicit** (`norn serve` by hand, or
  the service): once the hello verifies the host at the endpoint and reports it
  auto-launched, the starting host asks it over the authenticated wire route to drain and
  exit, waits up to the release bound for the lock to come free, then takes the lock and
  the port; past the bound it refuses. An auto-launched host binds only its resolved
  endpoint, so in the ordinary case the endpoint the starter dials is the holder's.
- **An explicit host holds it:** the start refuses, logs that a norn host already serves
  this channel, and exits nonzero. An explicit host is never displaced.
- **A launched start finds the lock held and a verified host answers** — a launch race
  lost, or any host already serving: it exits at once with a status that means a host
  serves this channel, and the CLI that launched it dials again.
- **The lock is held and nothing answers at the endpoint:** any start, explicit or
  launched, keeps dialing while it waits for the lock, up to the release bound, and decides
  as soon as the lock comes free (as for a free lock) or a verified host answers (as
  above). Past the bound with the lock still held and no host answering, a launched start
  exits with a distinct status that means only that the channel is held, and the CLI dials
  once more; if
  nothing answers there it reports only what it knows — the channel lock is held and
  nothing answers at this endpoint, so a host may be starting, stopping or serving another
  endpoint — and does not launch again. An explicit start refuses with the same facts.
- **A foreign process holds the port while the lock is free:** the start refuses, logs the
  port and how to choose another, and exits nonzero. The refusal holds against a holder
  bound to the wildcard address as well as to loopback, since BSD socket rules let a
  loopback bind succeed beside a same-user wildcard holder.

**Two channel-wide bounds keep every wait finite.** The **release bound** is a constant of
the channel, independent of any process's settings: it is the most a stopping host may take
from closing its listener to freeing the lock, and the most any start waits on a held lock,
so a waiter never gives up on a host that is still releasing, whatever drain setting either
process read. Every valid `drain_bound` plus the shutdown margin fits inside it. The
**start bound** is the most a starting host may take from taking the lock to listening, the
token mint's wait on the token file's lock included; past it the start releases the lock,
logs what it was waiting on, and exits nonzero.

**Accepted gap.** After `[endpoint]`'s port changes, or under a `--config` naming another
file, while an auto-launched host serves on the old port, an explicit start reaches no host
at its endpoint while the lock is held. Past the release bound it refuses as above, until
that host idles out within `auto_exit_after`.

Self-update uses the same takeover: a new CLI that finds an older auto-launched host asks it
to exit and launches its own. An older explicit host is never stopped; the CLI reports the
build mismatch and says to restart it.

**Lifetimes inside the process.** An idle vault detaches after `idle_after` (default one
hour) in either kind of host — the host's idle release, at the `LifecyclePolicy::idle_after`
`norn-serve` builds it from the serving settings — and the process keeps running and
accepting requests. Re-attaching an unchanged vault derives nothing, writes no row and
opens each document once. **The first request after a detach or an auto-launch is
answered, not refused**, and the route makes it so rather than the host. The route
dispatches every request at once, so early admission during a build from zero and every
immediate refusal — a parked or untrusted entry — pass through unchanged. Only when the
host answers `host/entry-not-ready` because the entry is warming or its coverage is on its
way back does the route dispatch again, each retry a fresh demand, until the entry answers
or `ready_wait` (default 30 seconds) has passed; past it the route returns that refusal. A
retry that finds the vault standing untrusted, because an attempt begun after the request
arrived failed, answers that refusal instead of dispatching again; a failed attempt begun
before the request arrived, which the request only joined, is asked past by one more
dispatch. A
request that met a detach in flight is attached by its retry's fresh demand. The host's
read contract is unchanged — a read that settles over a change still waits for the facts
it met, and an early-admitted read during a build from zero still answers early — and the
retry, over only those `host/entry-not-ready` refusals, is the route's.

**Stopping and recovering.** SIGTERM or Ctrl-C drains: the host closes its listener, lets
in-flight requests finish within `drain_bound` (default 10 seconds, capped below the
release bound), releases its maintainer locks and the channel lock, and exits 0, freeing
the channel lock within the release bound of closing its listener. At the drain bound a
read still running is cut off with its transport closing, and an apply still running is
answered from its progress record before the process exits: the answer it already gave,
`host/apply-outcome-unknown` with the plan once publication began, or `host/apply-not-run`
before it began, so the client knows whether to resend, and a resend of the same plan
finishes it. The drain's bound is the process's, not the host library's: at
`drain_bound` the route answers what is still running from what the host already records,
and the process exits at `drain_bound` plus the shutdown margin at the latest, by a timer
thread's `_exit` that waits for nothing, the host's own destruction included; the kernel
frees every lock with the process ([Stopping](#stopping)). A host killed outright, during a write included,
reaches `Ready` when started again through the heal path with no lost or torn document,
and a multi-document apply killed partway is finished by resending its plan.

### The endpoint, the bearer token and the hello

**The endpoint is a convention, not a discovery.** A channel has one loopback port (live
28471, dev 28472). `config.toml`'s `[endpoint]` table may set another, and `norn-config`
resolves the endpoint from it for the host and the client alike, so a host and a client
reading the same file agree. `norn serve --port`, the client's `--port` and a `--config`
naming another file override it for one invocation, and agreeing then is the caller's job.
`port = 0` is refused. There is no endpoint file and no discovery handshake.

**The host mints the bearer token at its first start** ([ADR
0053](decisions/0053-one-host-per-channel-started-only-by-norn-serve.md)). Whenever `norn
serve` starts and the channel's token file holds no token, it mints exactly one, labelled
`default`, of 32 bytes from the operating system's random source, and writes it create-if-absent under
the token file's lock — `norn-config`'s `tokens::mutate` holds the lock across the read and
the rename — so two hosts starting at once mint one token, not two. An unreadable token
file refuses the start, with a log line naming the file and the fix. The host is the only
mint site: service install never touches the token file, because its unit's first `norn
serve` mints where the file is empty; a client mints nothing; and the token commands are
requests to the host, which mints the bytes and stores them. Every stored token is valid;
a label names one token so it can be revoked, and carries no scope. Nothing prints a token.

**The token commands** are `norn token add LABEL`, `norn token list` and `norn token
revoke LABEL`, each one installation-scoped request on the authenticated native wire
route (`token_add`, `token_list`, `token_revoke`) and none of them an MCP tool. `token
add` draws 32 bytes from the operating system's random source, as the first-start mint
does, and stores them under the label through `tokens::mutate`; its report carries the
label, the `created` stamp and the token file's path, and the secret is read from that
file, as an external MCP client reads it. `token list` reports each label and its
`created` stamp. `token revoke` removes the label, and the bearer middleware refuses the
token from the next request's check of the file. No report, refusal, help text or log
line carries a secret: a refusal names a label or the file. The refusals are
`token/label-taken` (conflict) for a label already stored, `token/unknown-label`
(missing) for a revocation of a label not stored, `token/last-token` (conflict) for a
revocation that would leave the file with no token — which would refuse every client,
the CLI included, until a restart minted a new `default` — and `token/file-unwritable`
(operator action) where the file could not be read or replaced, or where the operating
system's random source refused a new token's bytes. `token add` and `token
revoke` are possible mutations: an answer lost after the request was sent ends the
command with exit 7, which points at `token list`, and the request is not sent again.

**A token change is seen on the next request, with no reload.** The bearer middleware holds
the parsed token set and a fingerprint of the file: device, inode, size, modification time
and change time. Each request takes the fingerprint once, through `norn-config`; on any
difference — or a fingerprint that cannot be taken, or while a refusal is held — it takes
the fingerprint again, then reads, and holds that second fingerprint with what the read answered, so an edit landing
between the two is seen on the next request. A revocation, a hand edit included, takes effect on the next
request with no restart and no reload endpoint. The kernel sets the change time on every
write and on any attempt to restore the modification time, so an in-place, same-size edit
is seen. **A fingerprint younger than the filesystem's clock is read past.** File times
are stamped at tick granularity — about 4 ms on ext4, 2 s on FAT — so two same-size
changes inside one tick, an in-place edit or a replacement renamed over the file that
reuses its inode number, can leave the fingerprint the first one left. The fingerprint
therefore carries the wall-clock moment it was taken, read right after the stat, and is
**racy** until the file's later time, modification or change, stands 3 s before that
moment (FAT's 2 s tick with a margin), or while that time is after it. An unchanged racy fingerprint is a change (git's
"racy timestamp" rule): every request within 3 s of a change takes a second fingerprint
and reads, and each holds a later moment, so the holder settles back to one fingerprint and
no read about 3 s after the last change. Declared limit: the rule trusts the file's times
and the clock the moment is read from to be one clock, so a change can be missed until the
next one on a filesystem whose times are coarser than 3 s, on a filesystem whose times come
from another machine's clock behind this one's, when the wall clock is stepped back far
enough after a fingerprint settles that a later same-size edit is stamped with the earlier
one's times, or after a store through a shared memory mapping of the file, which a
filesystem need not stamp store by store. The fingerprint is the file's own, so a mode change on the
config directory alone is not a change: the directory's mode is judged at the next read.
**A failed re-read fails closed**: when the file changed and no longer reads — a TOML
error, an illegal label, an empty secret, a mode reaching beyond its owner, a file over
1 MiB, or anything but a regular file at the name — or its fingerprint keeps failing,
every request is refused until it reads again, and the log names the file and the fix,
because keeping the old set would keep a revoked token working. While a refusal is held
every request reads the file again, so a refusal that lifts with the file unchanged — a
config directory tightened back to owner-only — lifts on the next request. An unchanged, settled file costs one fingerprint per request
and no read of it, and authentication is one token lookup by label or by secret, never a
walk over the stored tokens.

**The bearer's wire form** is `Authorization: Bearer <lowercase hex>`: the hex of the
token's stored secret bytes, decoded by `norn-wire`'s one strict codec, so a secret has one
spelling; the scheme is matched without regard to case, as HTTP's are, and a request with
two `Authorization` values is refused. The middleware looks a bearer up by the SHA-256 of
its decoded bytes in an index built only when a check replaces the held set, then compares
the presented bytes with the stored secret in constant time: one lookup, never a walk over
the tokens, and a digest hit that is not the secret is still refused. Each request's check —
one fingerprint, and a read only when it changed — runs inline on the I/O thread, the hello's
included; neither waits on a blocking pool. No bearer, a malformed one, or one that names no
stored token answers 401 `serve/unauthorized`; the fail-closed state answers 500
`serve/token-file-unreadable` to every request, the hello included, before any bearer or
hello body is read, and the log says so once, on entering the state, naming the file and the fix. An
authenticated request to a path with no route answers 404 with an empty body.

**A client verifies the host before it sends a bearer** ([ADR
0054](decisions/0054-a-client-verifies-the-host-before-it-sends-a-bearer.md)). The hello is
the one exchange the bearer middleware admits without a bearer; it carries no request and
reveals nothing a local peer could use. The client sends the label of the token it holds
and a random nonce. The host answers with its channel, build identity and launch kind and
both ends of this connection as it sees them — its own local socket address and the
client's socket address, each an IP and a port, IPv4-mapped forms normalized — and an
HMAC keyed by that one labelled token (one lookup, whatever the number of tokens) over the
nonce and every fact the answer states. The client refuses unless the HMAC verifies,
the host's reported socket address is the address the client dialed, and the reported
client socket address is the client's own local socket address on this connection; it then
reports that host verification failed, naming both possible causes without asserting either: the credential
may have changed since the client read it, or something other than a norn host holds the
port. It never sends its bearer after a failed hello. **Every dialer runs the hello as the
first exchange of every connection it opens** — the CLI, the stdio-MCP shim, the takeover
dial and the self-update takeover — and a reopened or pooled connection is no exception, so
no connection carries a bearer without its own verified hello. That defeats another local
user who binds the port while no host holds it to collect the next bearer, including one
who relays the hello to a real host serving the channel on another port, or to one that
has since bound the same port: the answer names the connection it was computed on, both
ends, and the operating system lets no second connection share a connection's four-part
address, so a relay's own connection to the host cannot report the dialer's. The host
listens only on the exact resolved loopback address, never on a wildcard or a second
address. A client whose
hello reports a build other than its own refuses with a "restart the host" resolution,
except that it replaces an auto-launched host through the takeover. The hello's shape and
the drain request's are versioned and kept stable across releases, so a newer build can
verify and retire an older host.

#### The hello and the drain request, v1

Both shapes are `norn-wire`'s, frozen at first release: a newer build keeps answering them
at `/v1/hello` and `/v1/control/drain`, and a change a v1 dialer could not read is a new
path. A v1 reader ignores a field it does not know, so a field may be added to an answer,
and none may be added to the MAC input. Every body, request and answer, is a JSON object
naming each key once: an array, or a key given twice, does not parse.

The hello's request is `{"label": "...", "nonce": "<64 lowercase hex>"}`: the label of the
token the dialer holds and 32 random bytes, sent as `POST /v1/hello`, the one exchange the
bearer middleware does not stand in front of (any other method at that path meets it). The
hello makes its one check of the token file before it reads the body, so while the file
fails closed every hello answers 500 `serve/token-file-unreadable`, whatever its body. Its
body is capped at 4 KiB (`norn-wire`'s `HELLO_BODY_BYTES`): over the cap, by its declared
length or by what arrives, it answers 413 `serve/request-too-large` before it is read whole.
The label and the nonce arrive as text and are read after the body parses, so a body of this
shape whose label names no stored token, is not a token label at all, or whose nonce is not
64 lowercase hexadecimal digits answers 401 `serve/hello-refused`, while a body that is not
this shape at all answers 400 `serve/bad-request`. The answer is:

```json
{
  "version": 1,
  "channel": "dev",
  "build": "0.1.0+3f2a9c1e",
  "launch": "explicit",
  "state": "serving",
  "host": "127.0.0.1:28472",
  "client": "127.0.0.1:54121",
  "mac": "<64 lowercase hex>"
}
```

`channel` is `dev` or `live`, `launch` is `explicit` or `auto`, and `state` is `serving`
or `draining`. `host` and `client` are this connection's local and peer socket addresses
as the host's socket reports them, written `ip:port` (an IPv6 address as `[ip]:port`), an
IPv4-mapped IPv6 address written as the IPv4 address it maps. `norn-wire` normalizes them
in one function both halves call, so the dialer compares the spelling the host wrote.
`mac` is HMAC-SHA256, keyed by the labelled token's secret bytes, over this input:

| Bytes | Content |
|---|---|
| 13 | The ASCII `norn-hello-v1` |
| 1 | A zero byte |
| 4 + 32 | The nonce's raw bytes |
| 4 + n | `channel` |
| 4 + n | `build` |
| 4 + n | `launch` |
| 4 + n | `state` |
| 4 + n | `host` |
| 4 + n | `client` |

Each field after the zero byte is preceded by its length as a 4-byte big-endian integer,
and each string field is its wire spelling. Every answer field but `version` and `mac` is
under the MAC. The host and every dialer build these bytes through one `norn-wire`
function over the same answer facts and nonce, so the two halves cannot drift.

**The dialer's half is shared the same way.** Both dialers — `norn-client`'s, which the CLI
and the stdio bridge open every connection with, and `norn-serve`'s takeover dial — dial
only a loopback socket address, from a socket whose one option, `SO_REUSEADDR`, is set once
before it connects; present `default` if the token set holds it, otherwise the label that
sorts first (`Tokens::dialer_token`); read no more than 4 KiB of the answer before parsing
it; read the reply by its status and code (`HelloReply`); verify the MAC in constant time
under the token they read, first; and only then compare the facts with the connection
through one `norn-wire` function (`HelloFacts::check_connection`): the channel, the host end
against the address dialed, the client end against the dialer's own end, each normalized. A
verified connection is the only way a dialer sends its bearer, and only on that connection;
any failure closes it unsent. Both report a failed dial as one `norn-wire` type
(`HelloFailure`), so its text is written once. A 401 `serve/hello-refused` carries no MAC,
so it is reported as any other failed verification is: host verification failed, naming
both causes without asserting either. The one exception is a 500
`serve/token-file-unreadable`, reported as what a listener at the endpoint said — that the
token file is unreadable — since it is unverified, and not as a verification failure.
Neither dialer sets a timeout; its caller bounds the dial.

The drain request is `POST /v1/control/drain` with the bearer and the body `{}`, exempt
from the in-flight bound, its body capped at 4 KiB, and its token work run inline on the I/O
thread as the hello's is, so a busy host can still be retired. An auto-launched host sets
`draining`, closes its listener, and only then answers 202 `{"version": 1, "draining":
true}` on the request's connection — by the time the dialer reads the 202, no new connection
can reach it — and drains. An explicit host answers 409 `serve/drain-refused` and keeps
serving: the host's own guard, beside the dialer's check of `launch`. A host already
draining answers 503 `serve/draining`. A dialer reads the reply through `norn-wire`'s
`DrainReply`: a 202, or a 503 whose code is `serve/draining`, is draining; a 409 whose code
is `serve/drain-refused` is an explicit host; anything else is no verified answer.

The `serve/` codes the server answers for itself carry nothing beyond the code, each as
an error envelope with `Content-Type: application/json`: `serve/bad-request` (400: a body
that is not the route's shape, or that did not arrive in time), `serve/unauthorized` (401:
no bearer, or one that matches no stored token), `serve/hello-refused` (401),
`serve/request-too-large` (413: a body over the route's bound, refused before it was read
whole), `serve/token-file-unreadable` (500: the fail-closed state), `serve/unknown-verb` (404),
`serve/busy` (503), `serve/draining` (503), `serve/outcome-unknown` (503) and
`serve/drain-refused` (409). Each status is its code's fault class's
([Fault classes and status mapping](#fault-classes-and-status-mapping)).

**The counters route exists only under `norn-serve`'s `counters` feature**, which the `norn`
package forwards as its own `counters` so a test build of the binary carries it; a shipped
build does not. `GET /v1/debug/counters`, behind the bearer, answers one JSON object of
counter name to integer, cumulative over the host's life except for the one gauge,
`serve.alive_tasks`. A bar reads it before and after its workload and asserts on the delta,
counting the second read's own fingerprint and lookup.

| Counter | Counts |
|---|---|
| `serve.token_fingerprints`, `serve.token_file_reads`, `serve.token_lookups` | The token file's fingerprints, its reads, and the lookups by label or by digest |
| `serve.dispatches` | Host calls: each pool closure that won its claim's `waiting → started`, including a retry answered from where the vault stands |
| `serve.ready_retries` | Of those, the readiness retry's turns: a re-dispatch, or an answer read from where the vault stands without dispatching a verb |
| `serve.connections_visited` | Entries of a connection list a request walked; the route keeps none, so it stays zero |
| `serve.body_bytes_encoded` | Bytes of every wire and `/mcp` answer body, reports, results and refusals alike |
| `serve.report_bytes` | Bytes of the verb reports among them; for a `/mcp` call, the report's own bytes, not the result's |
| `serve.alive_tasks` | A gauge: the serving runtime's tasks alive at the read, the read's own connection task among them (tokio's `num_alive_tasks`) |
| `mcp.tool_list_derivations` | Tool-list derivations this process made: 1 for its life |
| `mcp.messages`, `mcp.calls` | `/mcp` messages read, and of those the `tools/call`s that resolved to a served tool, counted before the pre-dispatch reads, so a call refused at those reads (a missing `vault`) or by the wait before dispatch (busy, draining) is counted though nothing was dispatched |
| `mcp.translate_us` | Microseconds `/mcp` calls spent checking and splicing modes and composing results |
| `host.request.requests`, `host.request.statements`, `host.request.vm_steps`, `host.request.fs_reads`, `host.request.registrations_visited`, `host.request.entries_visited` | The host's per-request tallies, summed over every wire request |
| `host.jobs.*` | The host's job account of the work no one request owns: documents opened and read by a build, stats, directory entries walked, documents derived, changesets applied, documents upserted and deleted, content, structure, finding and full-text rows written, recoveries, rebuilds and from-zero builds |

Under the same feature every wire answer carries `x-norn-host-time-us`: microseconds from the
request's first dispatch to its answer being ready, the host-time term of the overhead clock.

**The host's readings are `norn-host`'s `evidence` feature**, which `norn-serve/counters`
turns on and `induced-failure` implies: a read-only, process-cumulative reading set,
`Host::evidence()`, with no fault seam. It holds the job account, and the per-request tallies
`Host::tallied` takes around each wire dispatch. A read is measured on the thread that runs
it: a `norn-fs` read window around the call, the statements and VM steps of the snapshot the
answer was read from, and the registrations and serving-set entries it looked at, each kept in
that thread's storage, so concurrent requests never mix. An apply is measured on the worker
that runs its job: the worker records the job's reads and its snapshots' statements on the
apply's `ApplyProgress` before the answer is sent, and `PendingApply::wait` hands that tally
to the waiting thread, so a write verb is measured like a read. The tallies are written on
every build and read only under the feature; a `channel-live` artifact carries neither
`counters` nor `evidence`.

**The serving bars run on the real process.** `serve_counters` varies document,
registration, token and idle-connection counts independently against a Ready vault
(an early answer carries its warming trust, so its bytes are not a settled read's),
repeats requests as a growing control, and compares read and apply request tallies with the
same fixture through an in-process host composed from the production constants.
Its cycle bar waits for idle detach and Ready re-attach, opens and closes
connections and edits the token file, then compares the child's descriptor and
thread counts at the same unattached phase with one cycle's; the MCP cycle bar compares
`serve.alive_tasks` beside them, so a task a request leaves behind fails it even when it
holds no thread and no descriptor. Both serving pools spawn eagerly and never
retire, so there is no keep-alive to wait out. The wire suite retains the
readiness-retry, no-walk, transport and unchanged re-attach evidence.
`serve_memory` measures attach, read and plan peaks through the measuring
launcher, subtracting the minimum of three null servers of the same binary,
listening without registrations. Each server is held to its work: every document
of its tree attached, the read mix's eight pinned answers, and the targets each
write of the shared planning workload (repair, set, move and delete) lands. Once each server, null or measured, first
answers, the suite makes its executable wholly resident through
`/proc/<pid>/mem`, and it checks that the executable is wholly resident at two
sampled points, after that prefault and before SIGTERM. The code term is then
the file's mapped size at those points and cancels, rather than depending on how
far fault-around reached in the page cache. It does not show the executable
resident throughout the run: under memory pressure, pages reclaimed and faulted
back between the samples could lower the recorded peak. Its 300- and 2,000-document pairs hold attach
growth beside authored ceilings, and its ratios (the attach pair, and reads over
attach) divide whole-process peaks, so the null's noise reaches neither term. Full regression's memory
job adopts these cases. `norn-host`'s in-process memory suite keeps the heap pairs
over the same read mix and planning workload, and the fixed cost of a host with an
empty attach, which a server without a registration does not measure.

**External MCP clients read the token file and cannot verify the host.** An HTTP MCP
client reads the secret from the channel's token file, whose path and format are a
documented external contract and the named exception to invariant 11's one API, and sends a
plain bearer with no hello. That limitation is declared rather than closed: on a machine
shared with an untrusted local user, run the host as a service, so the port stays held.

### The wire route, v1

`POST /v1/wire/{verb}`, behind the bearer, where `{verb}` is `norn_wire::Verb`'s wire name and
the body is that verb's params type as JSON. An answer is 200 with the verb's report as JSON,
or a non-2xx status with an `ErrorEnvelope` as JSON.

A vault address of `{"by":"name","name":"notes"}` retains its original meaning.
The conditional form `{"by":"resolved","registration":{…}}` selects by the
registration's name and requires equality of all four recorded fields, including
the exact root spelling, schema source and watch backend. An identical registration
after restart or removal and re-registration satisfies the check. This does not
pin filesystem objects or re-evaluate containment. A plan's root identity check
remains independent. Registry changes (`vault_set` and `vault_unregister`) take
the same registration object in place of the bare string in `name`. Neither
form permits lookup by root. Existing named requests and answers remain valid.
Older hosts reject the new tag or object instead of silently dropping a condition.
MCP derives both forms from the same schemas. Rust callers constructing registry
changes by name can still use `new`, and the two params' `name` fields now hold
`RegistrationTarget`.

The host checks the immutable registration of the entry handle it uses for a
read, status, reload, preview or apply. An entry withdrawn before its gate admits
the operation refuses work. Once admitted, the usual demand, claim and job epoch
rules apply. Registry edits and removals check under the existing registration
lock before withdrawal or discard. No lock spans the client's two requests.
The precondition does not change the selection used for retained count cursors.

- **One route table, and no verb logic but the token commands'.** `norn-serve`'s `wire::dispatch` maps each verb to
  its params type and the typed `norn-host` method that answers it: parse, call, encode. A
  read crosses as its `VaultAnswer`, without the builder's work. `Verb` is
  `#[non_exhaustive]` to `norn-serve`, so a test walks `Verb::ALL` and holds each verb to
  being routed or on the route table's not-served list, which answers 404
  `serve/unknown-verb` until its phase; the list is empty today. **The token commands are
  answered by `norn-serve` itself** (`token_verbs`), not by `norn-host`: the host process is
  the mint site, so `token_add`, `token_list` and `token_revoke` — the installation-scoped
  verbs, whose addressing is `installation` — read and write the channel's token file
  through `norn-config`. `token_list` runs on the read pool; `token_add` and `token_revoke`
  run on the mutation pool under no vault's turn, since the token file's own lock
  serializes them, and are answered `serve/outcome-unknown` at the drain bound.
  `transition_prepare`, also installation-scoped and native-only, is not among them: it is
  routed to `norn-host`'s preparation like any verb, runs on the mutation pool under no
  vault's turn, since the registration lock and the ledger's own lock serialize it, and is
  answered `serve/outcome-unknown` at the drain bound.
- **A path that names no served verb**, another method on the route, and any other path
  behind the bearer are 404 `serve/unknown-verb`. A body that does not parse as the verb's
  params is 400 `serve/bad-request`, and nothing is dispatched.
- **A host-death error has a code, and stops the host.** `vault_reload`'s outer `HostError`
  (`WorkerStopped`) carries no wire code; it is answered 503 `serve/outcome-unknown`, since
  whether the reload took effect is not known. The first request to meet it logs that the
  host's worker stopped and that it is exiting to be started again, and triggers the stop:
  the process exits 1, through the bounded drain every stop runs. A host call that unwinds
  is answered `serve/outcome-unknown` too.

#### Fault classes and status mapping

Whether a failure is worth asking again follows from the code **and** the detail, so the
class is decided over both, in `norn-wire`: `ErrorEnvelope::fault_class()` matches each
code's detail, and the detail enums the class depends on (`UntrustedReason`, `ReadFailure`),
with no wildcard, so a code or a variant of those enums does not compile until it is classed.
`FaultClass` is closed, deliberately not `#[non_exhaustive]`, and `norn-serve` maps it to a
status with an exhaustive match; every refusal the server answers takes its status from its
class. `ReasonCode::ALL` lists every code, and the class and status tests walk it.

| `FaultClass` | Status | Members |
|---|---|---|
| `Request` — the caller must change the request | 400 | `serve/bad-request`; every `request/*`; `vault/unreadable-bound` |
| `Unauthorized` | 401 | `serve/unauthorized`; `serve/hello-refused` |
| `Missing` — the request names something not there | 404 | `serve/unknown-verb`; `host/unknown-vault`; `vault/unknown-target`; `vault/unknown-rule`; `token/unknown-label` |
| `Conflict` — state the caller can change, or must re-plan or re-choose against | 409 | `vault/ambiguous-root`; `vault/ambiguous-target`; `host/already-served`; `host/registration-changed`; `host/duplicate-root`; `host/transition-unapproved`; `vault/transition-withheld` with `RegenerationUnapproved`; `serve/report-stale`; `host/shared-schema`; `vault/cursor-order-changed`; `vault/plan-refused`; `vault/root-changed`; `vault/migration-refused`; `engine/not-enabled`; `serve/drain-refused`; `host/read-failed` with `CountCursorExpired`; `token/label-taken`; `token/last-token` |
| `TooLarge` | 413 | `serve/request-too-large` |
| `Unavailable` — the same request, asked again, may succeed | 503 | `host/entry-not-ready`; `host/maintainer-contended`; `host/entry-held`; `host/reader-unavailable`; `vault/reload-busy`; `host/apply-outcome-unknown`; `vault/plan-interrupted`; `serve/outcome-unknown`; `engine/unavailable`; `serve/draining`; `serve/busy`; `host/entry-untrusted` with `WatcherOverflow`, `WatcherLost`, `StoreDamagedRebuilding` or `StoreDamagedAwaitingDemand`; `host/read-failed` with `CountResultCapacity`, `CountResultBusy`, `CountResult`, `Statement` or `UnreadableDocument` |
| `Operator` — a setting, a file or the environment must change | 500 | `serve/token-file-unreadable`; `serve/host-unprepared`; `host/transition-ledger-refused`; `vault/transition-withheld` with `Blocked`; `host/entry-untrusted` with `EnvironmentalRefusal`, `SchemaUnreadable` or `ControlFileRefused`; `host/read-failed` with `CountResultTooLarge`; `host/registry-unwritable`; `vault/write-failed`; `vault/reload-failed`; `vault/root-unavailable`; `token/file-unwritable` |
| `Defect` — a host defect | 500 | `host/entry-untrusted` with `LegUnwound`; `host/read-failed` with `DeclarationNotPinned`; `engine/failed` |

`host/apply-not-run` takes its cause's class: the apply is worth resending exactly when what
kept it from running is worth asking about again, and nothing was written in any case.

#### Connections and admission

| Bound | Value | Over it |
|---|---|---|
| Open connections | 512 | Accept pauses; further connects wait in the listen backlog (64), then the kernel refuses |
| Requests in flight on the wire route, dispatched or waiting | 64 | 503 `serve/busy`, at once |
| Idle keep-alive between requests | 30 s | Connection closed |
| Request head, from the accept for the first request and from its first byte after | 5 s | Connection closed, unanswered |
| Request body arrival, from its head | 30 s | 400 `serve/bad-request`, connection closed; the hello's body included |
| Wire request body | 256 MiB | 413 `serve/request-too-large` before the body is read whole, connection closed |

The hello and the drain request are exempt from the in-flight bound, and their bodies are
bounded at 4 KiB. The connection bounds are timers on the I/O runtime, not socket options,
and hyper's own header timeout is not used: it would run while a kept-alive connection sits
idle. A request's in-flight slot is taken before its body is read and given back only once
nothing of the request can run any more: its last host call has returned, or the job queued
for it was taken up and ran nothing. So at most 64 bodies are buffered or queued at once, a
request whose client disconnected included. The body cap is a declared limit set well above
any realistic batch: the largest plan the realistic fixture profile produces, one that
creates every document of its 10,000-document scale (seed 7), encodes to 50,181,398 bytes,
about 19% of the cap; at the profile's own 2,000 documents it is 9,719,292 bytes.

**Two fixed blocking pools run host calls**, spawned when the host starts and living as long
as it does: the read pool, at the read connections plus 4 threads, and the mutation pool, at
8. Mutations are every write verb, the registration verbs, `init`, `vault migrate`,
`vault reload`, the token changes `token_add` and `token_revoke`, and `transition_prepare`. **A vault's mutations take at most one mutation thread at a time**: the rest
wait on that vault's async semaphore, holding no thread. The vault is read off the body on
the I/O thread — the address a vault verb names, the plan's for an apply, the name for the
registration verbs — before the body is parsed whole on the pool. The semaphores are kept
for the vaults with a mutation in flight and no more. tokio's own blocking pool runs no host
call, and no async type reaches `norn-host`.

**Each admitted request has one claim**, a small atomic state machine with sequentially
consistent atomics; whoever makes a terminal transition sends the request's one answer:

| From | To | By | When | Answer |
|---|---|---|---|---|
| (admission) | `waiting` | the route | admitted, before its first dispatch | none yet |
| `waiting` | `started` | the pool closure | just before it calls the host | the host's, by the route |
| `waiting` | `refused` | the drain's sweep, or the route's re-check | the drain has begun | 503 `serve/draining`: nothing ran |
| `waiting` | `expired` | the deadline timer, or the route's re-check | the deadline passed | the last `host/entry-not-ready` where an attempt answered `Warming`, else 503 `serve/busy`: nothing ran |
| `started` | `waiting` | the route | the attempt answered `Warming`, no drain, deadline not passed | none yet: the retry pauses, then re-dispatches |
| `started` | `refused` | the route | the attempt answered `Warming` and the drain has begun | 503 `serve/draining` |
| `started` | `expired` | the route | the attempt answered `Warming` and the deadline passed | that `host/entry-not-ready` |
| `started` | `answered` | the route | any other answer | the host's |

A closure whose `waiting → started` fails runs nothing. Every entry into `waiting` — admission
and the reset after `Warming` — is followed, before any dispatch, by a read of the draining
flag and then of the deadline, so a claim entering `waiting` is either seen by the drain's
sweep or sees the flag, and is either expired by the timer or sees the deadline passed.
**A request whose client disconnects is answered by no one, and nothing of it runs after
its going but a call already started.** hyper drops the request mid-wait; a claim still
`waiting` then moves to `refused`, so the job queued for it calls nothing, and a call already
`started` keeps the request's vault turn, in-flight slot and place in the drain's sweep until
it returns, so a vault's mutations never run two at once and the sweep sees every claim that
could still start.
**Every wait a request makes ends at one deadline**, its first dispatch plus `ready_wait`:
the wait for its vault's mutation turn, for a pool thread, and the readiness retry's pauses.
What the drain calls is in place — the draining flag, the sweep that moves every waiting claim
to `refused` and wakes its request, and the `serve/draining` answers, a request arriving after
the flag included; the bounded drain calls them ([Stopping](#stopping)).

**The readiness retry** re-dispatches a `host/entry-not-ready` whose detail is
`NotReady::Warming`, in any phase, and nothing else: `Unattached` and every other code pass
through at once, and nothing is dispatched after an answer. **A request answers the verdict
of an attempt begun after it arrived, and a retry never restarts an attempt its request saw
fail.** The host stamps when a demand last began work on an entry — the attach, recovery,
rebuild or reconcile a demand schedules, or the re-attach a release hands on to. Before each
re-dispatch, on the pool thread, the retry reads without a demand whether the vault stands
untrusted from work begun at or after the request arrived (`Host::refusal_of_work_begun_since`);
where it does, that attempt failed, whichever request's demand began it, and the retry
answers that `host/entry-untrusted` refusal, with its cause, in place of a dispatch that would
demand another attempt. Where the failed work began before the request arrived — the first
dispatch joined an attempt already running, or a reconcile lost its watcher with no demand
behind it — the retry dispatches again, and that demand begins a fresh attempt or joins one
begun since, whose verdict the request answers. So a request sees at most two attempts, and
a request after the cause is fixed never answers a verdict reached before the fix. It pauses 50 ms before its first
re-dispatch, doubling each pause to a 1 s cap, each an async timer on the I/O runtime, until
the entry answers or the deadline passes. So a request makes at most as many re-dispatches as
the pauses 50, 100, 200, 400, 800 ms, then 1 s each, whose running sum stays within
`ready_wait`: 33 at the default 30 s.

### The start, the takeover and the launch race

A start is explicit (`norn serve`) or launched (with the hidden `--auto-launched` marker,
which refuses `--port`: a launched host binds only its resolved endpoint). "Verified" means
the hello passed the dialer's check on that connection.

1. **Settings.** The settings file is read and the endpoint resolved. A bad file or port
   refuses: exit 1. Nothing is locked yet.
2. **Try `serve.lock`.** Taken: step 5. Refused (a link at the name, a permission refusal):
   exit 1 naming the path.
3. **The lock is held.** The deadline is now + the release bound, and the takeover cap
   starts. Each poll, then the poll interval, until the deadline or the cap: try the lock;
   take the token file's fingerprint, re-reading the set where it changed, and dial the
   endpoint within the dial bound. No token, an unreadable token file, a refused connect, a
   timeout or a failed verification is no verified answer, and no bearer is sent. A verified
   `draining` answer resets the deadline to now + the release bound, never past the cap. A
   verified `serving` answer ends a launched start with exit 10, and an explicit start
   meeting an explicit host with exit 1. An explicit start meeting an auto-launched host
   sends no drain it could not wait out (now + the drain's dial bound + the release bound
   past the cap: exit 1, saying how many drains it sent); otherwise it sends the drain
   request on the same connection within the drain's own dial bound. A 202, a 503
   `serve/draining` or no answer in time counts as draining and resets the deadline, never
   past the cap; a 409 is an explicit host. It keeps dialing every poll, so a launched host
   that takes the freed lock first is verified and drained in turn, and while a drain it sent
   may still be outstanding it tries the lock alone every 10 ms, ahead of a launched start's
   100 ms poll.
4. **The deadline or the cap passed** with the lock held: the start logs the facts — the
   channel lock is held and nothing verified answers at this endpoint, so a host may be
   starting, stopping or serving another endpoint; deleting `serve.lock` does not stop that
   host and is not a fix; and each thing it observed: a listener that failed verification,
   naming both causes; a token file it could not read; a listener that said its token file is
   unreadable, as an unverified answer; how many drains it sent, and that the lock was still
   held by a holder it cannot name; a verified host draining when the wait ended. A launched
   start exits 11, an explicit one 1.
5. **`serve.lock` is taken.** The start-bound watchdog is armed. The start logs each wait as
   it enters it — the token file's lock, the registry, the host's construction, the port
   check, the bind — mints where the file holds none, reads the registry and builds the
   host. **The port check** binds a probe socket to the wildcard address of the endpoint's
   family at its port, with `SO_REUSEADDR` and without `SO_REUSEPORT`, and closes it:
   `SO_REUSEADDR` passes sockets in TIME_WAIT — the previous host's, a dialer's, since
   dialers set it too — and never a listener, on the wildcard or on loopback. A refusal dials
   the endpoint once: a verified host of this channel (its lock file was removed) ends the
   start "a norn host already serves this channel", exit 1 (launched: 10); anything else is
   "a process holds the port", exit 1. The IPv4 wildcard alone is probed: the endpoint is an
   IPv4 loopback address, a listener bound only to the IPv6 wildcard receives no connection a
   dialer of it makes, and a dual-stack one meets the IPv4 probe already. The bind is on the
   exact resolved loopback address with the same options; a port taken between the probe and
   the bind is refused there. Then the watchdog is disarmed and the host logs `listening`.
6. **The watchdog fires** — the start bound passed before listening: `_exit(1)`, writing
   nothing; the wait was logged when it was entered.

A SIGTERM, SIGINT or SIGHUP (SIGHUP under the inherited-ignore rule) before listening ends the
start at once with exit 1, freeing the lock if the start held it.

**Accepted windows.** A launched start can win the lock a drained host frees; the explicit
start drains it in turn, and the cap bounds the whole wait, so losing outright ends with a
true report and exit 1, and running the start again succeeds. Two holders in a row — a
stopping holder, then a second start slow to listen — can reach a waiter's deadline inside
the second's start bound; the report is still true.

| Bound | Value | What it bounds |
|---|---|---|
| `drain_bound` | default 10 s, cap 20 s | Listener close to the last in-flight request finishing |
| Shutdown margin | 5 s | `drain_bound`'s end to process exit |
| Start bound | 10 s | Taking `serve.lock` to listening |
| Dial bound | 1 s | One connect plus one hello while a start waits on a held lock; the takeover's drain request has a dial bound of its own |
| Poll interval | 100 ms | Between one held-lock poll and the next |
| Release bound | 40 s | Listener close to `serve.lock` coming free, for any stopping host; and the longest a start waits on a held lock with no verified answer, from its last deadline reset |
| Takeover cap | 80 s | One start's whole held-lock wait, however many resets |

These are constants of `norn-serve`, the same in every process of every channel, and
`drain_bound` is clamped to its cap, so no setting either process read breaks the release
bound's inequality: it must exceed the start bound + the drain cap + the margin + two dial
bounds + the poll interval, 37.1 s, since a waiter may first meet a lock another start took a
moment before, which listens at the end of its start bound, closes its listener between two
of the waiter's polls and takes the largest drain and the margin. A test holds the inequality
over the constants.

**The holder rechecks its lock's name every 5 s**, against the descriptor it holds now. A
name that differs (someone deleted or replaced `serve.lock`) is taken again where it is free:
the new handle is adopted, the old closed, and the host keeps serving — deleting the lock
alone never stops a host. Where another start holds the re-made name, the holder tries each
tick; held past one start bound plus one tick, the holder concludes a second host serves the
channel on another endpoint, logs it, and drains, exiting 1. A recheck or re-take that
errors warns and tries again next tick. Declared: a person who deletes the lock and starts a
second host on another port gets two hosts for at most 45 s, and a restart loop of same-port
starts can look like one long holder, so the holder drains though no second host serves.

### The installation check

**`norn serve --check` judges the installation this binary would inherit, with this
binary's own readers.** It is the candidate's host-side startup validation path, entered by
the composition root through `serve` in a check-only invocation, and it is the validation a
version change is to run before it replaces an executable; no installer or updater invokes
it yet. It never dials a host: a host already serving
the channel, whatever its build, is neither asked nor touched, so the answer is the invoked
build's judgment and never the installed build's. `vault reload --dry-run` asks the running
host and cannot stand in for it. It is a bounded check of installation inputs, never a
query or mutation path; vault requests stay on verified loopback.

**What it does not do.** It takes no channel lock and no maintainer lock, binds no port,
mints no token and returns no secret, takes over or drains no host, starts no watcher,
activates no config and opens no database writably: no heal, no migration, no rebuild, and
no write-ahead log or shared-memory file that was not already there. It reads no Markdown
body and computes no embedding. It writes no transition record; preparing a version change
is a separate, host-owned step that revalidates what this reported
([Version transitions and first use](#version-transitions-and-first-use)).

**Where it runs.** `norn-client` parses `serve --check` with the global `--config` and
`--port` and `serve`'s own `--format`. The composition root hands the `serve` command one **check
entry**, a function from the first two to `norn-wire`'s `CompatibilityReport`, and
that entry is `norn-serve`'s `check`. `norn-serve` resolves the directories and reads the
serving settings exactly as a start's step 1 does, validates them into the host's policies
as a start does before it constructs the host, and hands the directories to `norn-host`'s
installation check, which owns the judgment. `norn-config` parses every machine file and
control file, `norn-fs` reads each root and control file, and `norn-store` and
`norn-semantic` judge their databases at rest through `norn-db`'s at-rest inspection,
which runs the open ceremony's own verdicts over a sealed read-only connection. The client
renders the report through the one rendering seam and exits with its status. `serve`
declares the check's report as its result, so `--format` works as on every reporting
command; a start, which prints no result, is taken by the client's routing middleware before
the action, and `--format` without `--check` or `--prepare` is a usage error. The check
entry and the preparation entry ([Version transitions and first use](#version-transitions-and-first-use))
are the two in-process calls between the two sides, and neither is a vault request: std
paths, a port and, for preparation, the reviewed report and its approvals go in, a
`norn-wire` value comes out, and no client code reads the registry, the ledger, a vault or
a database ([invariant 1](#boundary-invariants)). The check reads and never mutates;
preparation is the one that writes, and it writes only the ledger, through `norn-host`.

**What it inspects, and what bounds it.** On the machine: the settings file, with its
warnings kept as warnings; the config directory; the token file's format and whether it
holds a dialer's token, never a secret; the registry file, whose format version this
build must read; and the transition ledger, on the grounds its host refuses it. For each registration: its name, root, schema source (the default
`.norn/schema.yaml` or an external path) and watch setting; the root; the schema and the
authored `.norn/config.toml`, read and parsed by the readers an attach uses; the engine
settings they declare; and the derived store and semantic sidecar in the vault's derived
directory, judged by their pinned metadata. The cost follows registrations, control files
and database metadata, never documents: one stat and listing of each root, at most two
control-file reads and two database inspections per registration. The report carries those
counts as `cost`, and the suites hold them constant as a vault's document count grows.

**One class per registration**, the most severe that applies:

| Class | When |
|---|---|
| `compatible` | Everything reads, and the derived state is the shape this build writes, for the model it embeds with. |
| `lossless_work` | The main index must be built from the vault, or rebuilt: no store yet, or a store whose schema version, DDL, derivation or unfinished construction this build discards, or whose pages are damaged. Embeddings are kept and reconciled by model and input hash. |
| `embeddings_discarded` | The semantic sidecar was written for another model, schema version or shape and would be rebuilt from zero, so current semantic coverage is lost until it is recomputed. |
| `offline` | Nothing stands at the root's path. Only an unavailable root is offline. |
| `blocked` | A control file or the configured schema source cannot be read or parsed; the schema states a version or grammar this build cannot act on; the root stands but is not a readable directory; or a database could not be read, so the risk is unknown. |

A missing default schema or config file is the empty default, exactly as at attach, and no
finding. A configured schema source that names nothing blocks, since the operator named
that file. A read failure is never an empty vault. Optional settings keep their severity:
a refused `[engine.semantic]` section is a warning, because an attach serves the vault with
the engine off. Keys of the vault config this build reads past are reported as `ignored` findings, since a
newer build may give them meaning: a top-level key of the vault config other than `engine`,
an engine section no engine of this build owns, and a key an engine's section reader does
not read. Unknown keys in the machine settings are `warning` findings, as a start logs
them, and an unknown key in a registry entry is not reported. The path order a store's rows were derived under is proven only by watch
coverage, which the check does not start; a moved order is a lossless rebuild at attach, so
the check can understate lossless work and never misses loss.

**On the machine**, a settings file that does not read, serving settings the host cannot
use, and a token file, registry or transition ledger this build refuses — a mode open to
others, a format version ahead of this build, bytes that do not parse — block, each naming
its path and the remedy. An absent settings file, token file, registry or ledger is the
normal first-run state.

**The process output** is the report on stdout in the requested format, and nothing on
stderr once the check has run. The report names the target build identity, the verdict,
the machine findings, each registration with its class, findings and planned work, and the
cost. The exit status is the verdict: 0 when every registration is `compatible` or needs
only `lossless_work`; 8 when nothing blocks but a decision is owed, because embeddings
would be discarded or a root is offline; 9 when a machine or registration finding blocks.
A usage error exits 2. Format evolution follows the project's development rule: prefer
additive, compatible changes, and the first incompatible change ships a tested lossless
reverse step or documents why a downgrade must stop.

### Version transitions and first use

**No registration is opened lossily by a build that has not judged it.** The installation
check is a snapshot taken before an executable is replaced; this section is what holds
across the replacement, the restart and the first use after it. The host owns it end to
end: it writes one machine file, the **transition ledger**, decides every transition, and
is that file's only reader and writer. The installer and the CLI never read or write the
ledger or the registry, and a receipt or file an installer drops grants nothing.

**The ledger.** `transitions.toml` in the channel's config directory, beside the registry,
mode `0600`, written through `norn-config`'s one locked mutation (its own
`.transitions.toml.lock`, the atomic rename and both fsyncs) and read under the same 1 MiB
cap. It carries `version = 1` and one table per registration name, `[vaults.<name>]`:

| Key | Holds |
|---|---|
| `root`, `schema_source`, `poll_backend` | The registration the record was written for, field for field as the registry spells it. |
| `root_identity` | The root's identity when the record was written; absent where the root was unavailable. |
| `activated` | The build identity that last opened this registration safely. Absent until one has. |
| `pending` | A prepared transition, present from preparation until the safe activation that consumes it: `previous` and `target` build identities, `direction` (`upgrade`, `downgrade`, `same_version` or `unknown`), the class the target's check reported, and `offline = true` where the root was unavailable when it was prepared. |
| `pending.consent` | Regeneration consent for this registration only: the target build, the root identity and the discard the report named. Absent where none was given. |

A record matches its registration when the three registration fields are equal. A record
that does not match was written for something else: its consent is void, and the record is
refreshed to the registry's fields by the next activation. Consent is never moved to
another root: an absent root identity, or one that differs from the root's identity now,
voids it. A ledger file this build refuses — a `version` above 1, a key under `pending` this
build does not read, a mode open to others, bytes that do not parse — parks every
registration under `host/transition-ledger-refused`, naming the path and the remedy; the
host still starts, answers status, doctor and the token verbs, and opens nothing. An absent
ledger is the normal state before any build has activated a vault.

**When the guard runs.** An attach, after it takes the vault's maintainer lock and before it
opens the main store, reads the registration's record. The guard runs when this build may be
meeting the registration's state for the first time, and only then:

- another build activated the registration;
- no build has activated it, and its derived directory already holds a store or a sidecar,
  which a build before the ledger wrote; or
- a `pending` record names this build as its `target`.

Otherwise the attach is an ordinary attach and costs one ledger read: a restart of the same
build writes nothing, and a new registration, with no record and no derived state, attaches
as it always has and records its activation. Only a version change triggers the guard. A
model or engine change the user makes in the vault's own config, and a `vault set` of the
schema source or the watch setting, are not transitions, and the attach treats them as it
always has. Every path that opens a registration is an attach, so the guard covers startup,
the first demand, early reads, background work, MCP and the CLI alike; nothing is served
from the registration, early or otherwise, before the guard has decided.

**What the guard decides.** It runs the installation check's own judgment over this one
registration, under the maintainer lock, with this build's readers, so a judgment made
before the replacement is never trusted at the moment of the open:

| Class now | The attach |
|---|---|
| `compatible`, `lossless_work` | Proceeds. Where another build activated it, the attachment carries a `version_transition` advisory naming that build, this build, the direction and the planned work; compatible embeddings are kept and reconciled by model and input hash. |
| `embeddings_discarded` | Proceeds only with consent that still matches: a `pending` record whose `target` is this build, a matching record, an equal root identity and the same discard. Otherwise the entry parks under `vault/transition-withheld` (`regeneration_unapproved`), naming the discard and the two ways on: agent-assisted migration, or `norn vault rebuild --vault NAME` with regeneration approval. |
| `offline` | Fails as an attach over an unavailable root fails. The ledger is untouched, so the obligation stands until the root returns and a later attach runs the guard again. |
| `blocked` | Parks under `vault/transition-withheld` (`blocked`), carrying the check's findings: the cause, the path and the remedy. A rebuild cannot repair unreadable authored config, so the remedy names the migration. |

Proceeding records the activation: once the main store has opened under this build, one
ledger mutation sets `activated` to this build and refreshes the three registration fields
and the root identity. The same mutation removes `pending` where its `target` is this build,
or where neither its `target` nor its `previous` is this build, since a safe check by a
third build supersedes it. A build equal to `pending.previous` never removes or rewrites
`pending`, so a host that kept serving the old build cannot consume what was prepared for
its successor. Nothing has published yet when the mutation lands; a crash before it leaves
the obligation, so the next attach runs the guard again. A failed open, a park and an
unavailable root record nothing. Each guarded attach is serialized by the maintainer lock
and the entry's normal lifecycle, so a withheld or blocked registration holds back no
other: its peers attach and serve as before.

**What withdraws a transition park.** The guard's parks are withdrawn by the callers that
withdraw the registry's parks: a demand asking for the acquisition that classifies the
registration again, whose attach runs the guard again over what stands then, so a repaired
config, a repaired ledger or newly prepared consent takes effect at the next such demand. A
read withdraws neither, as it withdraws no park. A registration edit and an unregistration
are admitted over a transition park, unlike the registry's parks, because they are among
its remedies: an edit to the schema source answers a `blocked` park whose source names
nothing.

**Preparation.** `norn serve --prepare --report FILE` is the host-owned step a version change
runs after the operator has reviewed `serve --check`'s report and before the executable is
replaced. It is the composition root's second entry into the serving side, beside the check
([invariant 1](#boundary-invariants)): std paths, a port, the report and the approvals go
in, and a `norn-wire` `TransitionReceipt` or refusal comes out, which the client renders
through the one rendering seam with `serve`'s `--format`. It runs from the build that is to
be installed. It reads the report (`-` reads stdin) and refuses with `serve/report-stale`
where the report's target build is not this build, or where, after it runs the check again
with its own readers, any registration's identity, class or planned work differs from the
report, so an approval binds only what was shown. It then builds one typed
`TransitionRequest`: the target build, and for each registration its fields, root identity,
class, and the approvals the flags grant. `--allow-offline` approves marking unavailable
roots dirty for a downgrade; an upgrade marks them without approval and says so.
`--approve-regeneration NAME`, once per vault, approves the discard the report names for that
vault. No other flag, and no `--yes` or `--force`, approves regeneration. A report whose
verdict is blocked, by a machine finding or a registration, refuses before anything is sent
with the finding's own code, and so does a discard left unapproved, as
`host/transition-unapproved` naming each such vault.

The request goes to whichever host owns the channel, and never to two:

1. **Try `serve.lock`.** Taken: no host serves the channel. The step runs the host's
   preparation in this process under the lock — the registry read, each record revalidated,
   one ledger mutation — then frees the lock and exits. It binds no port, mints no token,
   starts no watcher, attaches nothing and opens no database.
2. **The lock is held.** The step dials the endpoint with the start's dial bound and its
   verification. A verified `serving` host gets `transition_prepare` with the request, behind
   the bearer. A verified `draining` host, or no verified answer, is polled as a start polls,
   trying the lock again each time, within the release bound; when the bound passes, it
   refuses as a start does in step 4 of [the start](#the-start-the-takeover-and-the-launch-race),
   naming what it observed.
3. **A host that does not know the verb** answers `serve/unknown-verb`. The step refuses with
   `serve/host-unprepared`, naming the running build and telling the operator to stop that
   host and run the step again; nothing is written.

The host's preparation revalidates each registration against the registry under the
registration lock: a name no longer registered is `host/unknown-vault`, a name registered
with other fields `host/registration-changed`, a root whose identity is not the one the
request carries `vault/root-changed`, and nothing is written for any registration when one
refuses. It derives each registration's `previous` build from the build of the host
answering the request where one answers, since that is the build installed, so that build's
own attach never takes the record for a third build's; otherwise from the record's
`activated`; otherwise `previous` is unknown. Only the stopped-host step has no such host.
`direction` compares the package versions of `previous` and `target` as semantic versions,
and an unknown `previous` is `unknown`. An unavailable root on a `downgrade` or `unknown`
transition without
`--allow-offline` refuses as `host/transition-unapproved`, since the preparation, not the
client, reads the record that decides the direction. It writes every `pending` record in one
ledger mutation, keeping `activated`, and answers a `TransitionReceipt` naming each record it
wrote with its direction. Preparation judges no format: it confirms that the report
describes the registrations that stand, so a host of an older build that knows the verb can
prepare for a newer one without reading its formats. A receipt lost to a timeout or a
dropped connection is `serve/outcome-unknown`, exit 7: the operator inspects `vault status`
before running the step again. Running it again with the same report writes the same
records.

**The refusals' classes.** `host/transition-ledger-refused` is `Operator`: the file must
change. `vault/transition-withheld` is `Conflict` with `regeneration_unapproved`, since the
caller changes the state by approving or rebuilding, and `Operator` with `blocked`.
`host/transition-unapproved` and `serve/report-stale` are `Conflict`: the operator approves,
or checks and reviews again. `serve/host-unprepared` is `Operator`: a running host must be
stopped. `serve --prepare` exits 0 with a receipt, takes each refusal's exit from its class as
every client refusal does, exits 7 where the outcome is unknown, 2 on a usage error, and 1
where it could neither take the lock nor reach a verified host.

**What a prepared record grants.** Only a build equal to its `target` reads its consent, so a
record prepared for a replacement that never landed grants the build still installed
nothing, and an explicit host that kept serving the old build attaches as before. A newer
version arriving while a record is pending leaves the obligation standing: that build's
guard runs, the consent is void for it, and an unavailable root stays dirty until a safe
check supersedes it. An unregistration removes the registration's record, except that one
keeping the derived state keeps the activated build and drops the pending record, since the
state it keeps is the activated build's; a `vault set` refreshes its registration fields and
voids its consent. Each is its own ledger mutation under the registration lock, after the
registry change it follows.

**This build is the oldest downgrade destination.** A build before the ledger ignores it, so it
cannot honor a dirty marker or withhold a discard. The downgrade flow refuses any destination
older than the first build that reads ledger version 1, and every later ledger version keeps a
reader of version 1's guard in each build that may be downgraded to.

**Reporting without an attach.** `vault status` carries each registration's `transition`: the
activated build, and a pending record's previous and target builds, direction, offline marker
and whether consent stands. A parked registration publishes its `vault/transition-withheld`
refusal as any park does, and a proceeding one carries its `version_transition` advisory.
`doctor` names a registration with a pending record, an offline marker or a withheld park as
wanting attention, and names a refused ledger as a machine finding. Until that attachment
first stands `Ready`, each answer read from it carries a `version_transition` answer
advisory, so a human client prints the upgrade or downgrade notice as a warning on stderr,
as it prints every answer advisory, and a machine client reads it in the answer's advisories;
a refusal reaches stderr as every refusal does. None of it is written inside a protocol
frame. The installation check classifies the ledger beside the registry and the token file:
absent, readable, or refused on the host's four grounds — its mode, a version above 1, a key
under `pending` this build does not read, or bytes that do not parse — each refusal naming
its path.

**Who touches the ledger:**

| Actor | Reads | Writes |
|---|---|---|
| An attach (`norn-host`) | The registration's record, under the maintainer lock | `activated`, the registration fields and root identity, and removal of `pending` where this build may remove it, after a safe open |
| Host startup, `vault status` and `doctor` (`norn-host`) | The file and each record, to report it | Nothing |
| Preparation (`norn-host`, in a serving host or under `serve.lock`) | Every record it writes | `pending` and its consent, in one mutation |
| Unregistration and `vault set` (`norn-host`) | The registration's record | Its removal, or, keeping the derived state, its pending record's removal; or its refreshed fields and voided consent; under the registration lock |
| The installation check (`norn-host`) | The file's mode, version, keys and bytes | Nothing |
| `norn-client`, an installer, `norn-mcp`, `norn-serve` | Nothing | Nothing |

`norn-serve` passes `transition_prepare` and the stopped-host step to `norn-host`, which alone
calls `norn-config`'s ledger surface; like the registry surface, that surface is host-only
and carries a symbol lint.

### Stopping

**Every stop is one drain**: SIGTERM, SIGINT, SIGHUP, an accepted drain request, an
auto-launched host's idle exit, a removed lock name another start held, and a stopped worker.

1. **Set `draining`**, set the drain's deadline at `drain_bound` from now, arm the hard exit
   at that deadline plus the shutdown margin, set the admission's draining flag and sweep
   every waiting claim to `refused`, then **close the listener**. A hello on an open
   connection reports `draining` from now on.
2. **Refuse new requests** on open connections with 503 `serve/draining`, a request whose
   body is still arriving included (answered without the rest being read, then closed).
   Requests waiting for a pool thread, their vault's mutation turn or the readiness retry are
   answered `serve/draining` by the sweep and never run.
3. **Wait** up to `drain_bound` for every in-flight request, where a request is in flight
   until its answer is flushed to its socket.
4. **At `drain_bound`**, each request still running is answered by its kind, each answer
   the drain's `started → answered`, and an answer the host gives later is discarded:
   - **An apply** (every write verb and `repair`): its pool thread, which waits for the apply
     in slices of at most 100 ms and reads the drain's deadline between them, abandons it
     through `PendingApply::abandon` with a `serve/draining` cause, and answers what the
     abandonment returns — the answer that already arrived; else `host/apply-outcome-unknown`
     with the plan once publication began; else `host/apply-not-run` with the cause and the
     plan where planning had finished. The abandoned mark and the job's check before
     publication are one lock's two holds, so an apply answered not run never begins
     publishing. Nothing reaches the vault before that check: staging writes shadows in the
     shadow home only, folders are made at publication, and an apply that stands down
     removes its shadows.
   - **A synchronous mutation** (`vault register`, `vault unregister`, `vault set`, `init`
     and `vault migrate` in apply mode, an activating `vault reload`, `token add`,
     `token revoke` and `transition_prepare`) returns 503
     `serve/outcome-unknown`. If the first request took effect and nothing else changed,
     a resend answers `host/already-served` for a register, `host/unknown-vault` for an
     unregister, `already_set_up` for `init` and `already_current` for a direct
     `vault migrate`. An expected migration whose targets have since landed
     no longer matches. Inspect the files and vault status after an unknown
     outcome before deciding on recovery.
     A repeated `vault reload` reloads the same files. A `vault set` by name sets the
     same values again. If a conditional `vault set` changed the registration, resending
     the original request returns `host/registration-changed` because its precondition
     no longer matches. Use `vault list` to check the current registration.
   - **A read**, a dry-run reload and an `init` or `vault migrate` preview among them: not
     answered; its connection closes with the process, and the drain does not wait for it.
     None of them writes anything, so a resend is safe.
5. **Flush and exit.** Each answer is flushed and its connection half-closed
   (`shutdown(SHUT_WR)`), so the client reads the answer and an end of stream rather than a
   reset; the remaining connections close; the host is dropped on a helper thread; and the
   process exits when that drop finishes, or at `drain_bound` + the margin at the latest by
   the timer thread's `_exit`, which writes nothing first. The kernel frees `serve.lock` and
   every maintainer lock with the process, and a write cut off there recovers through the
   heal path, as a `kill -9` does.

**Signals** are received by `sigwait` on a thread of their own, never the I/O thread, and
blocked in the main thread before any other thread is spawned, so a handled signal never
meets its default action once the process runs its first statement. SIGHUP is handled only
when the process did not inherit it as ignored, so `nohup norn serve` keeps ignoring it. A
SIGTERM or SIGINT received after an earlier SIGTERM or SIGINT, whatever began the drain, ends
the process at once with the timer thread's `_exit(1)`; a further SIGHUP is never a second
signal, since one terminal close can deliver it twice. Every log line goes through a bounded
queue to a log thread, a full queue dropping lines and counting them, so a sink nobody
drains — a stderr pipe nobody reads, a private log on a stalled disk — can delay neither a
start, a drain nor a hard exit.

**The idle exit** is an auto-launched host's alone: once no connection was accepted, no hello
answered and no request in flight for `auto_exit_after`, it drains and exits 0. An explicit
host never idle-exits.

| Status | Meaning | Who |
|---|---|---|
| 0 | Stopped after a drain that a signal, a drain request or the idle exit began | any |
| 1 | Refused or stopped abnormally: an explicit host serves this channel; a process holds the port; a bad settings file or port; an unreadable token or registry file; a lock that could not be taken; the start bound passed; a signal before listening; the held-lock wait or takeover cap ended (explicit start); another start took the channel after the lock file was removed; the host's worker stopped; a second SIGTERM or SIGINT during a drain | any |
| 2 | Usage error | any |
| 10 | A verified host serves this channel | launched start only |
| 11 | The channel lock is held and no verified host answers at this endpoint | launched start only |

10 and 11 are read only by the `norn-client` of the same build that launched the process, so
they need no cross-release stability.

### The routes and the server log

`norn-serve` serves the hello without a bearer and two routes behind the bearer middleware:

- **The native wire route**: wire params in, wire reports out, dispatched to `norn-host`,
  but for the token commands, which `norn-serve` answers itself.
  `norn-client` speaks it, and so do the takeover dial and the drain request.
- **MCP over Streamable HTTP at `/mcp`**: requests translated by `norn-mcp` into wire
  params, and wire reports into MCP responses. Every verb the wire route serves, except
  the native-only verbs (the token commands and `transition_prepare`), is an annotated, grouped tool, and tool schemas are derived once per process. The route is
  stateless: it issues no session id and keeps no session table, and idle keep-alive
  connections are bounded.

`norn-serve` holds no verb logic, with one named exception: the token commands
(`token_verbs`), which it answers because the host process is the mint site. The
architecture gate holds its dependency edges; that it otherwise only routes, authenticates
and translates is held by review, since a dependency graph cannot prove it. The serving side adds no wall-clock request timeout: the host keeps its
own bounds — the read settle bound and the background turn budget — and the process adds
`ready_wait` and `drain_bound`. A client applies its own timeout policy.

**The server log is a diagnostic stream, not output.** A foreground `norn serve` writes it
to stderr; an auto-launched host, which its launching client hands no stream, writes it to
the channel's private `serve.log` in the state directory (`norn-config`'s host log). The
log thread opens that file, never the start, so a log that cannot be opened costs the start
nothing: the thread writes the reason and every later line to stderr, and the launching
client has already told its caller. `norn-serve` owns the log: one plain-text line per lifecycle event — listening (channel and
port), a refused start with its reason and resolution, a token minted, a takeover, a settings or token
warning, draining, stopped — and request lines only when `request_log` is set. A request
line is written for every authenticated wire, MCP, drain and counters request, after its answer,
through the same bounded queue: `request: <verb-or-route> <status> <reason-code-or-ok>
<elapsed-us>us`, as in `request: find 200 ok 412us` or `request: control/drain 409
serve/drain-refused 88us`. The route is the verb the route table names, `mcp` for a `/mcp`
request answered without a call, `mcp/<verb>` for a `tools/call`, spelled from the
resolved verb, `control/drain`, `debug/counters`, or `unrouted` for a path that matched
none. A `/mcp` answer's reason is the wire code of an `isError` result, or
`jsonrpc/<code>` for a JSON-RPC error; no peer-controlled string,
bearer, body or vault content appears in the line, and a hello is not logged. A refused
start exits nonzero, so a service manager and a person both see the failure. Progress and
status text a command renders for a person is not this stream; it is output, and goes
through `norn-console`.

### Request flows

**Read — SQL-native.** Params arrive through `norn-serve` as wire types (protocol shape is
shed at the `norn-mcp` boundary); the host resolves the vault entry; a `norn-store` builder
emits SQL; SQLite answers; rows become a wire report. No repository tier, no domain-object
hydration. Warm requests assert zero derivation counters.

**The production attachment mints a reader pool without database I/O.** `norn-store`
binds a zero-I/O pool handle to a live `Store` and its epoch. Entry state holds that
handle beside the attachment, so reads proceed while a lifecycle job holds the store.
The host composes one `norn-store::ReadBudget` across its registrations through the
validated `ProductionPolicy.read_budget`. Its default is four actual connections and
a five-second idle grace; capacity must be at least two. Both are serving settings, read
from `config.toml`'s `[serve]` table by `norn-config` as below, and `norn-serve` hands them to
`ProductionPolicy::serving`, which validates them into the store's types.

**Serving settings are a file the host reads and never writes.** Machine settings live in
`config.toml` in each channel's config directory, beside `registry.toml` and `tokens.toml`.
They are machine-local state, never vault config, and the file is part of `norn-config`'s
shared machine surface (invariant 11), whose parser it is: the host reads `[endpoint]` and
`[serve]`, and the client reads `[endpoint]` and `[client]`. The serving keys and their
defaults:

| Table | Key | Default | What it sets |
|---|---|---|---|
| `[endpoint]` | `port` | 28471 live, 28472 dev | The channel's endpoint, for host and client alike; `0` is refused |
| `[serve]` | `read_connections` | 4 (minimum 2) | The host-wide read budget's capacity ([ADR 0042](decisions/0042-elastic-readers-and-concurrent-retained-results.md)) |
| `[serve]` | `read_idle_grace` | 5 s | The read budget's idle grace |
| `[serve]` | `count_result_max_bytes` | none | The operator quota on one retained count result (`CountRetentionPolicy::max_result_bytes`) |
| `[serve]` | `count_results_total_bytes` | none | The operator quota on all retained count results (`CountRetentionPolicy::total_bytes`) |
| `[serve]` | `background_threads` | 1 | The background lane's threads |
| `[serve]` | `background_turn_budget` | 100 ms | The background turn and maintenance leg budget |
| `[serve]` | `idle_after` | 1 h | When an idle vault detaches, in every host |
| `[serve]` | `auto_exit_after` | 30 min | When an auto-launched host exits idle; an explicit host ignores it |
| `[serve]` | `ready_wait` | 30 s | How long the route's readiness retry runs |
| `[serve]` | `drain_bound` | 10 s, capped below the release bound | How long a drain lets in-flight requests run |
| `[serve]` | `request_log` | off | Whether the server log carries request lines |

`norn serve` reads every key at start; until the first release a key may still be renamed without a migration.
The client reads `[client.aliases]` when looking up an unknown root command,
as [CLI aliases](#cli-aliases) describes. The host ignores `[client]`.

- **The host reads the file and never writes it**, so a person's comments and layout
  survive. No verb rewrites it.
- **Precedence:** a flag, then the file, then the built-in default. The global `--config`
  flag names another file.
- **Read once, at start.** A change takes effect when the host restarts; there is no live
  reload of serving settings.
- **A bad value degrades gracefully.** A file that does not parse, or an invalid `port`,
  refuses `norn serve`: the log line names the file, the line and the fix, and the process
  exits nonzero. An out-of-range knob (`read_connections = 1`) logs one warning and falls
  back to its default. An unknown key logs one warning and is ignored, which keeps a
  rollback to an older build starting on a newer file.

Source connections open lazily outside the entry gate with the read-only flag,
`query_only`, and a statement authorizer. The authorizer refuses settings changes,
writes and caller transaction control. Only the store establishes and ends snapshots.
Each read establishes its WAL snapshot under the entry gate in the same critical
section that samples trust. A read statement establishes the snapshot; deferred
`BEGIN` alone does not. SQL runs outside that gate on independent connections. It sees
the last committed increment, never blocks the writer, and may trail in-flight
derivation. Checkpointing remains passive.

A plain read reserves one connection. A multi-key continuation reserves source and
scratch connections together before establishing. A fresh multi-key first page
prefers that pair, reclaiming idle connections first. If only one slot is available
because the rest are active, it takes a complete source-only grant and answers through
the tuple-only fallback. No request holds a partial grant while waiting for another
slot. Warm source and result readers count in the grant and remain reusable.
Waiting derived stores take round-robin turns, with FIFO requests within each store.
The fairness key is the derived database path: separate registrations over one root
have separate turns. A mandatory pair at the head waits for both slots; later reads
cannot bypass it, even if one slot sits unused. Running reads are never preempted.
Idle capacity can be reclaimed immediately under pressure and otherwise shrinks to
zero after the grace, including through the dispatcher tick without new requests.
Opening, active, idle and retired-but-not-closed connections remain charged until
close. Private apply readers and source writers have separate worker and lifecycle
bounds.

Each active snapshot pins the WAL. Under sustained edits, overlapping snapshots can
prevent reset and grow WAL bytes until a gap permits progress. One population can
occupy a capacity of two, or two populations the default four; other reads can then
expire as reader-unavailable. Rotating across more active stores than the cap forces
cold opens. Increasing the cap trades memory and descriptors for concurrency.
SQLite's Unix backend may retain a closed reader's main-file descriptor while the
writer still locks that file, so idle shrinking does not promise zero extra process
descriptors across attached stores.

The one exception
is an apply job that matches a `where` target or reads its plan's links: it reads on a read
handle the store mints for the job alone — its own connection, never the entry's reader — so
no read waits behind it and it waits behind no read. The job mints that handle inside the
entry's claim the first time a `where` match or a link resolution reads through it, holds it
from there through planning, the applier's check, staging and publication, and gives it back
just before the apply's changeset commits. No store write lands while it is held: the job holds
the claim, its store is the one writer, and the changeset is the job's first write after its
intake. So the snapshot pins the write-ahead log across the apply's own file work and never
across a commit, a pin inside the price
[ADR 0029](decisions/0029-a-read-waits-for-the-facts-it-met.md) restates from ADR 0028 — a held
snapshot pinning the log against a passive checkpoint, here for as long as the plan's own
staging and publication take. **No acquisition waits for capacity or opens a connection under the entry gate.**
Under the gate it tries for a warm complete grant without blocking. Otherwise it
releases the gate, acquires and opens outside it, then retakes the gate under the
original deadline. It rechecks the pool identity and current stance before establishing.
A replaced pool gives its grant back; the read acquires the current pool under the
same deadline. Capacity waits, cold-open SQLite waits, snapshot-establishment waits
and gate retakes all consume that deadline. Before `BEGIN` and the first read, every
borrower resets the connection's busy timeout to the remaining bound. An exhausted
bound refuses before establishment. Synchronous filesystem calls cannot be cancelled;
a late open is refused and stays charged until it closes. The entry gate can take the
budget lock for bookkeeping; budget and result-registry code never takes an entry
gate. Metadata locks span no SQL, open or close.

The pool is retired before the store
closes on every closing path, and a read's hold is demand on the entry: it holds the entry's
demand for as long as the read runs, restarts the idle interval when it ends, and withdraws an
idle detach that is scheduled and not yet in flight — so **an idle teardown neither runs under
a read nor precedes one into the entry.** The hold buys nothing beyond that deferral. A
refusal, a host destruction, and a job leg failing its way into a release each reach the entry
without consulting a read, and a read in flight stops none of them. Through such a teardown the
read keeps answering from the handle it holds until it completes, and nothing promises the
database file outlives the teardown for it: that is the contract the read path states, and its
price is the accepted one: a read holds no coverage, so no teardown waits on it. [ADR
0042](decisions/0042-elastic-readers-and-concurrent-retained-results.md) records the rationale
and the priced costs.

**Hold acquisition is the read path's one adjudication, and the handle is its proof.** A
read reaches a reader only through a hold. A name the serving set does not hold is decided
at that lookup, before any entry gate is taken: the acquisition refuses as an unknown vault
and records nothing against anything. Over an entry, the acquisition reads the published
demand and the entry's retained reader fact under a hold of that entry's gate, and mints a
canonical unrestricted hold only where the demand is a serving state — `Ready`, or the healing of an entry that has
derived every fact a settling read met — and a canonical reader stands beside it; what the hold
carries with the handle is the published demand read in the gate hold that established its
snapshot, never the trust label a park outranks. An acquisition over an entry that settles
waits for it as the paragraph below states, and one that mints no hold serves nothing and
hands back one of two shapes, and the demand takes precedence: the published
demand itself — a warming entry with its phase, coverage on its way back, an untrusted
state, or a park under its own code — rendered through the mapping every other surface
renders that demand through, with one refusal added because a read cannot answer with a
state: a warming or unattached entry is refused as `host/entry-not-ready` carrying its phase
and counters, where a poll is answered with the state itself. An untrusted entry has the
recovery it owes demanded by the read, and the read answers under what that work publishes —
the warming of the recovery, refused as `host/entry-not-ready` — and under the untrusted state
it found, refused as `host/entry-untrusted` with its reason, only where no work is scheduled.
That warming is the attempt's prologue, which installs coverage and is where a root that is
gone or does not list, a control file that refuses, or a watcher that will not start fails;
entering it moves the entry's stance signal, and so does the move from it to the untrusted
state its failure publishes, so the route's readiness retry wakes on it and answers the failure with its cause
rather than demanding another attempt (see the readiness retry under the HTTP surface).
The one recovery a read does not demand is one only a change to the vault can answer — the
entry's own declaration withholds trust — while the entry has taken in no fact since the
attempt that failed; that read is refused as `host/entry-untrusted` with the cause, as the
demand-lease paragraph below states.
A park keeps its own code. Where the demand is serving, the refusal is reader-unavailable,
which is an entry serving every surface but this one.

**A from-zero build answers each read whose data it has completed, under [ADR
0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md).** Early reads run on
the canonical store under construction; a build creates no store beside it. Every
from-zero route — an attach after a create or an open-time rebuild, inline rung 3, the
`rebuild` leg, and the recovery or reload over the empty store an undeclarable attach
left — begins one construction under its claim once its steps have begun and before it
walks the vault. The construction binds a watcher authority captured for this build alone
(`Subscription::capture_build_authority`, which mints a fresh proof and invalidates the
one before it), the store's zero-I/O reader pool in the canonical read group, the pinned
content model and the store epoch. A build that captures no authority, or meets a park,
an out-of-service entry, a release or known damage, begins none, and its reads keep the
ordinary refusal. A construction begun under the gate replaces any earlier one, retiring
its pool and waking its waiters; no authority is reused.

The build publishes each step as it ends: names, content and structure once the roots
the step's closing take took have committed and the step's deferred indexes are built,
relations after the complete link-health judgment and re-judgment of every reach its
closing take requeued, and full text after the closing transaction. Publication binds the claim, the
build, the store epoch and an admitting authority under the entry gate, and a changed
claim or build, withdrawn authority, park, out-of-service entry, release or known damage
publishes nothing. It never publishes `Ready` or trust unbroken since `Ready`. `Ready`
closes the construction in the hold that publishes it, and a failed build or the end of
its claim closes it too. `norn_store::early` names, per read shape, the step whose end
admits it: a Find by field or path predicate, projection and order at content; a tag,
links-to or resolution part, and a body, links, headings, blocks, tags or findings
column, at structure; a `HasFinding` part and validate at relations; a text match and
search at full text. Every other shape — count, describe, a plan, a write, repair, and any
shape the table does not name — is served only at `Ready`. A hold taken before relations
publish reads each link's resolution and health, and every findings column and page, as
still loading; a document whose content is unreadable keeps its findings. Search reads its
lexical rung alone: semantic engines start after `Ready`, so a vector rung reads as an
engine still preparing.

A Get is admitted at vault-wide structure, or earlier once the build has published its
target ready: every candidate of the target's class has passed content and the resolved
document has passed structure, committed. A Get waiting for its step queues its target
with the build through a weak reference to its demand lease; duplicates share a slot, an
expired interest frees its slot, ready or not, and at most 256 distinct live targets are
held. A Get past that bound, or naming an undeclared field, waits for vault-wide
structure. The build drains the queue as the content and structure steps' first groups open and at
every content and structure chunk boundary inside an open group, within one budget of a
host chunk per boundary: per target, candidate resolution and content repeat until the
class holds no provisional name, then the resolved document runs structure. A target not
settled within the budget stays queued; a class over one chunk waits for vault-wide
structure. A drain that wrote or readied anything commits the open group before it
publishes the targets ready, so the reader's snapshot holds them; one with nothing pending
commits nothing. A document pulled ahead is skipped by the pass, so each file is still read
once.

A read whose step is not yet published waits; a read with no early capability, or one
over a withdrawn or absent construction, refuses at once. The first gate take, the wait
for a step, a capacity or cold-open wait and the gate retakes share the read's one
deadline, which no phase renews. Only a construction's begin, publication or closure and
its authority's withdrawal wake a waiter; progress counters never do. A wait that expires
is refused as `host/entry-not-ready` with the message "this vault is still being indexed"
and the published warming run, phase, step and counters. Startup, registration and registration
replacement observe the canonical store name outside entry gates: a vault with no store
there is provisional, so a read meeting its first attach waits for the build to begin, and
the end of a claim that began none closes it. An attach over existing storage — reused,
foreign, linked or unreadable — refuses at once, and one that rebuilds from zero refuses
until its build begins and waits after. A rebuild under a damage verdict refuses with that
verdict until its construction begins, then publishes warming and admits reads as a first
build does.

The build authority records accepted fact roots, bounded to 1,024 distinct roots.
A root touches itself and its descendants. A rooted Get waits only for roots on
its target's ancestor chain; a suffix Get waits for roots its resolution class
could name, including ancestors, and every directory-shaped root. Matching uses
the resolver's comparison key and ambiguity-ignore rules. Refused target spellings
conservatively touch every root. Only file create, remove and data-modify reports
are leaf roots; every other kind includes descendants, persistently for that root.

Each request fixes its fact sequence and target class when it first meets a construction.
Replacing that construction discards the meeting and compiles a new target class against
the replacement model. A touched Get and every vault-wide capability wait for outstanding roots through that
sequence. During Names, Content, Structure and Relations, the build takes roots from its own
open heal window ahead of the ordinary queue. The scoped walk resets touched names;
the same content and structure routines run them through the current step.
A taken root beneath a directory marked unlistable derives nothing, as a from-zero
build never lists there; a root at the directory itself lists it again.
Each requeue takes the window's roots once and never takes again; a step ends once the
roots its closing take took have run through it, and roots accepted after that take wait
for the next step's requeue. Committed derivation
satisfies the taken sequence and clears touched targets' ready flags, waking
waiters to resolve candidates again. During Relations, link health stays deferred
while accepted roots run through the same names, content and structure routines.
Before publishing each requeue, the store re-judges the changed classes and path
keys, the rewritten documents' outgoing links, and directory ranges whose marks
were filed or ended. Writers retain this reach across chunk commits, including
content and structure findings and relisted directories. After Relations' closing take
the build ends deferral, then publishes Relations. This costs the taken reach rather than
the vault, and the build's takes never outnumber its requeue calls, whatever the rate of
facts. Facts accepted after Relations' closing take remain for the pre-`Ready` reconcile,
which receives only untaken facts; a Get they touch and every vault-wide capability that
meets them wait for `Ready`. An untouched Get keeps answering, including after
Relations, with link resolution, health and findings rendered loading while any fact
is outstanding at admission. A fully published construction retains its authority
across the claim handoff into pre-`Ready` reconcile, closing at `Ready` or the reconcile's end.

Rescans, schema or control-path facts, root or backend coverage loss, dirty-root
widening and the 1,025th distinct root withdraw every capability. Construction
continues and reconciles before `Ready`. Recorded roots remain available for final
checks throughout construction: admission and final exposure refuse a concerning report
newer than the meeting while that root still owes derivation, or any concerning report
newer than admission even if the root no longer owes derivation. Facts newer than the
meeting never extend a wait; they refuse the read instead. A Get with known relations
also checks every root because its relation data reads the vault.
Watcher callbacks never take the entry gate. Recording a fact wakes nothing;
coverage withdrawal moves the stance signal and retires the construction's reader pool, so a read waiting there for capacity, which sleeps on the reader budget rather than the stance, refuses at once. Each early acquisition checks its build's root identity outside the entry gate and
watcher locks, and after a capacity or cold-open wait the establishing hold rechecks the
build, claim, authority and request shape. Before an early result is exposed — an answer
or a refusal its rows derived, such as an unknown or ambiguous target or a cursor
judgment — the read checks that no withdrawal known at that instant stands; storage and
resource failures keep their types. Healthy promotion and administrative teardown preserve
an established hold. Damage an early read meets is canonical damage: it is judged against
the construction's pool, withdraws the construction and takes the claim-bound rebuild;
an environmental failure stays reader-unavailable. Early holds share the host-wide reader
budget and the canonical read group, take source capacity only, and expose only the
operation they were admitted for — no unrestricted snapshot, count, plan ground or
mutation. An early answer carries the warming trust, store epoch and committed generation
of its hold, and a Find cursor continues across `Ready` under ordinary cursor judgment.

**A canonical read that meets a change waits for it, as [ADR
0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md) rules.** Warming splits
by stance, read under the entry gate beside the published demand: an entry that entered
warming from `Ready` with no withdrawal of trust in between — a polled batch, a reconcile
turn, a schema reload — settles. Every other state refuses canonical acquisition at once
with its reason, including the warming of a recovery or a rebuild entered from untrusted.
A request with an early capability that meets a from-zero build uses the admission
above. The trust
label does not say how warming was entered, so the entry's own state holds that fact: every
hold of the entry gate ends by recording whether trust has stood unbroken since `Ready`, and
moves the gate's stance signal where the hold changed the stance or how far the entry has
derived the facts it took in, or installed a reader over a settling entry. The bound runs from the read's first take of the entry gate and
covers the waits the read takes to establish its snapshot or to refuse: that first take, the
wait for the connection and the wait for the change together, and the retake of the gate after
each. **After those, a read never waits for the entry gate**, so a gate another holder keeps —
snapshot establishment under it included — holds a read no longer than its bound. What a read needs
of the entry beside its snapshot it reads under the hold that establishes the snapshot, which
carries it: the content model the store pins, and the ground a preview plans on. Each later take
tries the gate once and otherwise leaves its work for the next hold, which runs it before its
taker reads the entry: `ReadHold`'s drop gives its pin back that way once the snapshot has
ended; the dispatch in `begin_read`'s branch that schedules the entry's owed work and refuses
sends the job only where the gate is free, and a job it does not hand off stands, with the
claim held for it, for the dispatcher tick's retry; a queue slot a refused send gives back
goes back with the next hold, so that retry finds it free; and a read that met damage in the
store after its query work returned judges it under the hold it takes where the gate is free,
and otherwise leaves the judgement to the next hold, which re-reads the handle, an owed
rebuild, a park and a claim before it publishes the damage and schedules the rebuild. That read
is refused as reader-unavailable, since it read nothing under the gate that could answer it
otherwise. A first take that finds the
gate held past the bound refuses as reader-unavailable before the read records any demand,
and a read whose retake after the wait for the change meets a gate held past the bound
refuses as still indexing, with the demand it last read under the gate. Every batch the entry takes in that carries a fact moves its position in its fact
stream, and a reconcile turn that commits records that it has derived through the position it took its facts
at. A settling read records that position under the first hold that finds the entry settling,
gives the gate back, waits outside it on the signal, takes the gate again and reads the stance
afresh. It answers from the snapshot it establishes at the first of two things it observes:
the entry derived through the position it recorded with a reader standing, or `Ready`. The
answer carries what the entry then publishes, so a read answered while later facts are still
being derived says so: its trust is the healing that stands, and its generation is the store's
committed write generation. So a vault edited faster than one reconcile turn still answers, the
wait never runs until the vault falls quiet, and no read answers from the state before the
change it met. A schema reload retires the pool from its activation until the leg that
activates ends, so a read it settles answers once that leg installs another, `Ready` or
healing, and from that pool; the read refuses only where the entry is no longer settling or
serving. A read that first meets the entry while the reader the activation closed is not yet
replaced records, in place of the
position at that instant, the position once that leg has taken in its end drain, as the
reload paragraphs below say. Past a bound, a lifecycle policy value whose
production value is the 5-second settle ceiling, it refuses as `host/entry-not-ready` with the
message "this vault is still indexing a change". A teardown's publication moves the stance and
wakes every waiting read, which takes the gate again and refuses with what the entry then
publishes, unless the entry has reached `Ready` again before that retake; no teardown waits for
it. While a maintenance leg holds the entry — for its units' background turn budget plus one
unit, then the drain of the watcher batches observed meanwhile — the entry stays `Ready` without yet seeing an edit made moments before, so a read in
that window can miss it. A reload leg opens the same accepted gap from its fold's drain until
its end's drain, while it reads and judges its candidate, whether or not its fold found facts,
as the reload paragraphs below say. The store's verification opens no such window: it runs on the
background lane through read-only connections to the store, and its full-text check runs on a copy.

**A canonical read whose store finds its derived data damaged is answered by the entry.** After the
builder returns, where the read finds the entry gate free, one hold of it withdraws trust under
the store-damaged-rebuilding reason, owes and schedules the rebuild, and reads the demand it
published, so the read is refused as `host/entry-untrusted` with that reason and never as
`host/read-failed`. Where another holder has the gate, the read publishes nothing in a hold of
its own and is refused as reader-unavailable: the next hold judges the verdict afresh, as below,
and where the verdict is the entry's publishes it and schedules the rebuild, which the dispatcher
tick's retry sends. The
verdict is the entry's only where the entry still reads the handle the read ran on, owes no
rebuild already and stands unparked; every other read that meets damage publishes nothing and
schedules nothing. An entry whose damage another read or a leg already published, or that is
parked or has let the handle go, answers with the demand it publishes. An entry serving from a
handle that replaced the read's reads another store, and refuses the read as
reader-unavailable. Where a claim holds the entry — a leg running, a watcher poll, a job
scheduled against it — that claim publishes over the entry when it ends, so the verdict is not
written beneath it: the entry carries the damage to the claim's end, and the end of the job leg
or poll that leaves the entry free, or that would hand the claim to a queued apply, publishes
it and schedules the rebuild, with no further read. The read is refused meanwhile as reader-unavailable where the entry still serves
`Ready`, and with what the entry publishes otherwise. The carried verdict clears with the
store it names: a rebuild or a release drops it.

A read's hold is a demand lease, and it does what a lease does: it holds the entry's idle
interval open for as long as the read runs and restarts it when the hold drops, it clears
the idle deadline, it withdraws an idle detach that is scheduled and not yet in flight, and
it raises the recovery the entry owes, giving that demand back with the hold. Where the
entry is free to run it, the read's demand also schedules the work the entry owes, read as a
chain: the attach where the entry holds no coverage, and under that the rebuild it owes, the
recovery beneath that, and the reconcile where it owes neither. **A read's demand neither
raises nor schedules a recovery only a change to the vault can answer while nothing has
changed**, as [ADR 0042](decisions/0042-elastic-readers-and-concurrent-retained-results.md)
rules. A cause is held back when re-reading the vault's own bytes reaches the same verdict
and the change that heals it is a fact the watcher reports; every other cause retries, once
per request through the route's readiness retry. That recovery is the one owed where the
entry's own declaration withholds trust — a vault schema this build cannot read. A control
file that could not be read or does not parse is not held back: it is published as its own
`ControlFileRefused` cause, whichever leg met it, and each request tries it again, so the
request after the file is fixed answers on its first try.
The attach, recovery or rebuild that publishes that cause records the entry's position in the
stream of facts it takes in, unless it took in a fact while it ran; while the position stands
there, a read is refused as `host/entry-untrusted` with the cause and restarts nothing. No
reconcile runs over an entry owing a recovery, so a watcher fact is the one thing that moves
the position, and the next read's demand then asks for the recovery again. Any fact moves it,
not only one about a control file, because editors replace a control file through a
temporary file and a rename. A client's demand reads none of this, and every other recovery
a read meets is demanded as before. A vault schema whose `schema_source` lies outside the
watcher's coverage yields no fact when it changes, so only a client's demand or a reload
reads it again. The read then answers under
the state that work publishes, or under the state it found where the work publishes none —
an entry holding no coverage answers a read with the warming state of the attach the read
asked for, so the unattached state is one no read renders — and a workload of reads alone
keeps an attached vault attached and asks an untrusted vault to become answerable again. The
one move a read's demand leaves out is the park retirement: a read withdraws no park — the
registry's parks are withdrawn by a caller asking for the acquisition that classifies those
roots again, and a read asks for an answer — so a read against a parked entry refuses with
the park's own code, a refused identity and a duplicate root alike with a contended
maintainer, and schedules nothing. A refused acquisition records its demand the way a served
one does.

The attachment installs the zero-I/O pool under the gate hold that publishes trust,
binding the handle to that coverage and epoch. Pool creation does not run SQL.
Cold-open failures remain diagnostics beside the current pool and can be retried by
a later read. Environmental open failures, memory exhaustion, descriptor exhaustion
and busy failures refuse as reader-unavailable without scheduling a rebuild. Damage
met at source open or snapshot establishment follows the existing read-damage judgment,
including carrying the verdict to a running claim. Only that lifecycle path rebuilds;
the reader itself never runs a heal rung.

The host renders source and sidecar failures from typed facts, excluding driver words
that may contain derived database paths. Data-directory cleanup diagnostics also do
not expose the directory through read refusals. Vault-file failures can name the
registered vault paths. This keeps database connections inside their owning domain.

**Read evidence separates gate-held establishment from outside-gate acquisition.**
SQLite's statement trace counts statements actually begun on each thread, including
transaction control. A served establishment runs exactly two statements under the
gate: deferred `BEGIN` and the first read. Refused establishments have a separate
account. Zero-I/O pool minting contributes zero statements. Cold opens occur outside
the gate and stay out of the gate-held statement delta. The read account records
outside-gate acquisitions and gate retakes, including refused paths; a cold open and
a capacity wait can both require a retake. Budget census separately reports cumulative
opens, live and idle connections, waiting requests and the peak allocation.

The host reads suite exercises warm acquisitions without a retake, cold acquisitions
with no mint SQL under the gate, and bounded waits while capacity is occupied. Store
reader tests exercise independent snapshots, atomic pair grants, per-store fairness,
retirement and idle shrinking. Count tests exercise concurrent pages of one result,
shared populations, source-only fallback, transient result failures and burst reuse.

**A request is answered from one snapshot.** Every lane-1 statement a request runs takes its
rows from the snapshot its hold established — the store counts the snapshots established
through a reader, and an acquired request establishes exactly one — and the reading the
request carries names the trust state and the store generation at that snapshot; a semantic
rung reads its engine's sidecar instead and carries its own freshness in the answer's ladder declaration.
The content model a builder compiles the request against is the entry's record of the schema
its store pins, taken in the gate hold that establishes the snapshot. The attachment builds
that model off the store's own pin, the way every deriving act builds the declaration it
judges under, so a read and a derivation read one declaration out of one set of bytes; every
leg that pins a schema records the model in the hold that publishes it, and no read is served
between the pin and that hold, so a request is never compiled against a declaration its
snapshot does not pin.
The guarantee is one of transaction ownership: each source reader is an independent connection beside the
writer, so no write consumes the snapshot a request read and no later write executes inside
the request's snapshot transaction; and the snapshot is ended by the handle that opened it,
since a `COMMIT` or `ROLLBACK` composed over the connection is refused at preparation. A
precondition a read observed is the applier's to check again at the write.
The suffix-resolution ladder follows the same split. Targets resolve by **right-to-left,
segment-aligned path suffix** — `glossary` matches any `**/glossary.md`; `norn/glossary`
matches only `**/norn/glossary.md`; stem resolution is the one-segment case. A target's exact
vault path is read first, and a `./`, `../`, `/` or `vault://` target is a path, never a
suffix, as below. This is *the*
grammar across every target surface: CLI, MCP, wikilinks, filters. It is expressed as
`norn-wire` resolution types; `norn-text` parses link *syntax* only; execution is a store
builder with its own `EXPLAIN` bar and index support. Candidates emit as minimal
disambiguating suffixes, and the findings pillar indexes full candidate enumeration so the
wire's bounded head stays a head rather than becoming the query surface.

**Vault files are name-only link targets in `vault_files`.** Every regular file the vault
walk admits whose leaf carries a non-Markdown extension is indexed by path, normalized
path and suffix keys, admitting count, and generation. Its suffix keeps the extension
and is keyed in the document frame: the path with `.md` appended, normalized before
that `.md` is stripped, by the same function a target's suffix probe reads, so `photo.png`
and the document `photo.png.md` share the class `photo.png/`.
Where contextual lowercasing depends on what follows a name's last character, as with
final capital sigma, a suffix-addressed link spelling the folded character itself may
not reach a vault file that the file's own spelling reaches.
Path keys remain the comparison key of the file's own path.
Extensionless files, dot-led names (which the walk does not enter), excluded and
mechanism paths, control files and refused spellings contribute no target; refused file
spellings produce no finding. No file bytes
are read, and a file has neither a hash nor a tombstone. File births and deaths land in
the document changeset's transaction and re-judge the links under their class and path
keys. Heal and prune merge bounded pages of documents and files in the walk's order.
Resolver reads seek each table's indexes before merging bounded heads and summing totals.
Write-side link probes include files as constant candidates on both sides of a plan.
Document payload readers, search, schema judgment and document counts read `documents`
alone; a unique file target supplies no document record. Plans never move or delete files.

**One resolver compiles a target for its root**, and every surface that reads a class reads
it through that one: a find's `resolves` part, a get's target, a links-to part's target and
the backlinks it confirms, the suffix keys of the links a page carries, and the link-health
judgment, which reads each distinct key a link is held under once and keys the link's finding
by those keys — the classes a suffix-addressed link's keys open, and the paths a
path-addressed link spells — and by its candidates' naming classes: the classes each
candidate's minimal disambiguating suffix is read from, including both classes of any
spelling ending in `.md`. A finding's keys are its link's keys plus its candidates' naming classes, so a
change that renames a candidate reaches the finding that names it. Names compare by NFC under Unicode default lowercasing on every root, through
`norn-store::comparison_key`. Document and vault-file suffix and complete-path keys, link keys, class keys
and path keys use this one function. The document and vault-file suffix and path indexes, and the
link-key indexes seek the stored columns under `BINARY`. Case and canonical twins are all
candidates, and exact spelling takes no precedence. Only `.md` is optional: `photo.png`
names `photo.png` and `photo.png.md`, never `photo.md`; `v1.2` names `v1.2` and `v1.2.md`, never `v1.md`; and
`note.md` names both `note.md` and `note.md.md`. **The exact vault path comes first**
([ADR 0040](decisions/0040-a-link-resolves-as-obsidian-resolves-it.md)): a suffix target
names the candidates whose whole suffix key equals one of its keys — the candidates at its
exact paths — and every deeper member of its classes only where no admitted candidate stands
there. Every reader takes that step at one place: the class predicate a get, a find's
`resolves` and links-to parts and a candidate's minimal suffix read, and the merge of a
link's keys that the links column, link health's judgment and re-decision, backlinks and
the resolution change set read. It is an equality seek of each table's suffix-key index per key,
and exact members lead their key's head in ladder order, so its cost follows the candidates
at the exact paths. A target given with no document holding it, a get's or a delete's
`rewrite_to`, reads `/` from the vault root and has no folder for `./` or `../`, which name
nothing.
The vault schema's
ambiguity-ignore globs keep the places under them out of a class unless the target names the
ignored place: a target does where its segments reach that place's last segment, and a
one-segment target does only where the ignored document stands at the root, whose name is
the whole place. The globs and paths match under the comparison key, so `archive/**` ignores
`Archive/notes.md` on every root and canonical variants match too. Each document and vault-file row stores its admitting count, the fewest
segments a target spells that keeps the candidate in its class under the pinned declaration,
written by the changeset that derives the row; a pin that moves the ignore set is followed by
the heal that derives every row again. Every class read seeks each admitting count from
one to the target's segment count beside the comparison key, over each of the probe's
ranges, so it never reads the members its class keeps out. A head cuts each run in
ladder order before merging and cutting the union; a total sums the disjoint runs'
counts. Query path globs follow filesystem mechanics independently: a path part of a
find, a count or a validate matches with ASCII case folded where the store's order folds and bytewise where
it does not, so `find --path 'archive/**'` reaches `Archive/x.md` on a root that folds
and not on one that tells the two apart. A find's and a count's path range is read
in the same order; a validate's is its glob's folded range in the answer order, as the
validate builder's paragraph above states. A glob's work follows its
literal prefix's range, so a glob with no literal prefix, such as `**/*.MD`, reads every path
on either root. A tag facet's patterns name tags, not paths, and match under the tag fold on
every root.
**An answer orders paths one way on every root**: a find's pages, both sections of a field
sort and a validate's findings stand in `(path COLLATE NOCASE, path)` order whether the root
folds ASCII case or not. That order is the read machinery's, not the root's: a heal pages
stored documents in the root's proven order, because it merges them against a walk of the
root, and on a root that tells spellings apart that order is bytewise.
Class-scoped findings maintenance names a changed path's
class under the comparison key, the space every finding is filed in, so a finding is
re-decided when a document joins or leaves its class. Classes and probes are portable across
filesystem orders. Unnormalized finding keys are refused where they are filed.
Path-keyed findings maintenance is the same in the other key space: a
changed path — written, or killed, a rename's old path included — names its own exact path in
the comparison key space, and the changeset discards every finding keyed by that path, which no
class range reaches: a class key ends in the separator and ranges over what it prefixes, a
path key is matched by equality alone, and the two are filed in separate tables. A path key
outside the store's key space, or spelled as a class key, is refused where it is filed.
**An in-place rewrite that moves no anchor value names neither its class nor its path**
([ADR 0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md)):
an upsert of a readable document over a readable row that matches it byte for byte in its
path and in its suffix key, path key and admitting count, whose heading readings, heading
slugs and block ids — read from the replaced rows before the write discards them, and
compared as sets — equal the ones it writes. Every link another document holds reads the same
names and anchor values before and after it, so the findings standing under its class and
path are the ones a re-decision would file again, and they stand. Every other entry names its
class and path: a birth, a death, a vault file's birth or death, a provisional name, a
document left with its names alone, a names-only row read again, a range beneath an
unlistable directory, and an upsert whose matched facts differ from the row it replaces. A
respelling only a folding comparison calls the same path seeks no row at its bytes, so it is a
birth. **An in-place rewrite that moves an anchor value names its moved values instead**: the
heading readings, heading slugs and block ids that stand on one side of the comparison and not
the other, beside the document's keys. The re-decision reaches, by those alone, the anchored
links that could name the document and name one of those values, as the anchored-link index
below holds them. The link-health findings are keyed by
either kind of key, and the changeset that discards them re-decides the links they are about
and files them again in the same transaction: every link a written document holds, an
in-place rewrite's included; for each affected class, every link a finding standing under
the class was about, and every suffix-addressed link whose keys fall in the class; every
path-addressed link whose key is an affected path; every path-addressed link beneath a
directory whose mark the changeset files or ends; and, last, every anchored link naming a moved
value. Each link is judged once, but for one case the anchor arm below names. The class discard runs
inside the re-decision, a chunk of the class's findings at a time, and judges each link one
of them was about that no key of an affected class reaches: a finding keyed under the class
only through a candidate's naming class. A class's walk seeks a partial index holding suffix
keys alone, so a path key spelled under a folder named like the class's stem is never read.
A link-health finding carries every key its link is held under, so the discard reaching any
of them takes it before its link is judged again. Only the store files a link-health finding
or a finding about a link: a caller's door refuses both, and refuses a discard or a
replacement whose scope reaches a link-health kind.

**The anchored-link index holds each anchored link under its keys and its anchor values
together.** `link_anchor_keys` holds one row for each key in `link_keys` of a link that carries
an anchor, and each value that anchor is matched by: the anchor's text reading and its marked
reading, of kind `reading`, which a heading's reading matches; the anchor as written, of kind
`slug`, which a heading's slug matches; and a block reference, of kind `block`, which a block's
identifier matches. Its primary key is `(link, key, kind, value)`, so a marked reading equal
to the text reading is one row, and its rows are the key row's: a foreign key on `(link, key)`
cascades from `link_keys`, and the primary key leads with the columns that cascade seeks, so a
re-derivation's delete of a document's links reaches their anchor rows by seek, as it reaches
their keys through `link_keys_link`. One index, `link_anchor_keys_value`, orders the rows
`(kind, value, key, link)`. The keys that could name one document are a handful — each
segment-aligned prefix of its suffix key, and its path key, the same keys a links-to seek
reads — so the links that could name it and name one value are an equality seek at each of
them. A suffix key ends in the separator and a path key never does, so one index holds both
kinds without a partial predicate, and a seek never reads a key of the other kind. The value
leads with the key beside it, never alone: a common heading such as `Introduction` is named by
links to many documents, and a seek by value across the vault would read them all; and the key
is sought by equality, never as a class range, which would read the links naming the value in
every document the class holds. The primary key stands through a from-zero build, as
`link_keys_link` does; `link_anchor_keys_value` is built when the Structure step ends, beside
the link index, since no from-zero build reads it: no changeset during one writes an in-place
rewrite.

**The anchor arm runs last.** It walks, in order, each key an anchor-moving rewrite names —
the prefixes and path key of each document whose anchor values moved — and under each key each
value moved at a document holding that key, in kind and value order, and seeks the anchored
links held under that key that name that value. A link is judged at the first such seek that
reaches it, which is a predicate over the link's own keys and anchor values. A link whose
document the changeset wrote, one holding a suffix key in an affected class, one holding a path
key among the affected paths, and one holding a path key beneath a directory whose mark the
changeset files or ends were judged by their own arms and are skipped. A chunk of the arm first
discards the link-health findings about its own links, each by its holding document's path and
ordinal, as a from-zero build's judgment does, because no class or path discard reached them:
their names did not move. That discard is what keeps the one case exact where a link is judged
twice: a link an earlier arm judged only because a finding about it stood under a candidate's
naming class, which nothing in its own facts records. The anchor arm takes that finding and
files the same one again, a superset the narrowing admits.

**The re-decision holds a chunk and the keys the last chunk held.** It reads, judges and files
a chunk of links at a time, and after each chunk forgets what every key that chunk's links do
not hold names, in every arm alike: the heap a hub costs is a chunk and two chunks' keys, never
its in-links, and a link's keys outside the walk under way — its other optional `.md` class,
or the other path its rooted name spells — are held no longer than it is. A key held by
consecutive chunks is resolved once across them, and a key a later chunk holds after a chunk
that did not has its bounded head read again. What a key names is counted once per changeset:
the exact total of each key whose head filled is kept, one count per distinct filled key, so a
key resolved again never counts its candidates twice. Its statements follow
the keys something is held under: the affected classes and paths are asked about a chunk at a
time, one statement a chunk, and each walk runs only over a key a link or a finding is held
under, so a key nothing is held under — most of what a mass delete names — costs a share of
that one statement and no walk of its own.

The links table stores **syntactic facts only** — raw target, family, protocol, title, anchor,
span (a position in the whole file, frontmatter included, as every stored span is) and the top-level frontmatter field holding the link (`NULL` for a body link) — beside
two readings of them computed at the write, and resolution runs at query time
through this one grammar; resolved edges are never stored, and a materialized projection could
only ever arrive as keyed, invalidated derived state. The two readings are what judging a link
reads without resolving it: its address kind — addressed elsewhere or addressing the vault —
from the one addressing selector that a link's health reads, and the two readings its
heading anchor is matched by beside the anchor itself,
which the host takes from the section resolver and hands over inside the anchor. A link names
no place in one stored form, whether written with no fragment or an empty one, so whether it
carries an anchor is one predicate too. Each heading row carries its text's reading beside its
slug, so whether a document holds the heading or block a link's anchor names is one predicate
of equality seeks into that document: its headings by reading and by slug, and its blocks by
identifier.
Beside it, the link index holds each link under the keys its target spells in the
documents' own key space — a function of the link and its document's path, never of what
the vault holds — and backlinks are equality seeks of those keys, each link confirmed at the
read to name one document alone. How a target resolves **derives from
the fact, protocol first and the target's form second**: a written `protocol://` prefix
shadows the family, because the family says which grammar the author wrote and the protocol
says what the address is. A protocol-free target resolves by its form, alike in both families: opening
with `./` or `../` it is a path from the containing document's folder, opening with `/` a
path from the vault root, and otherwise a suffix address, and a path climbing above the
vault root names nothing.

**Derivation — attach, heal, watch.** Pure host composition. Cold attach walks
`fs.walk → text.parse → store.upsert`. Warm operation is watcher facts from `norn-fs`
driving scoped `norn-store` increments; the heal ladder splits across the same two seams
(see [the heal ladder](#2-the-heal-ladder)).

Full-text search and the stem trigram index are maintained transactionally inside the increment.
The full-text triggers are the index's only writer on a finished store; a from-zero build
holds no triggers while it runs and fills the index in committed batches from the stored
bodies in step 5, installing the triggers in the closing transaction that clears its mark ([ADR
0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md)).
The trigram index is a lane-1 projection of the document path alone, invalidated by the
derivation version. Embeddings are
lane-2 engine state: eventually consistent, held in the engine's sidecar database rather
than the lane-1 store ([ADR
0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md)). Vectors are versioned,
derived, rebuildable state — pure functions of (model id, version, content) — so a model
upgrade is a migration of the sidecar's derived state, never a change to the lane-1
schema.

**Vault configuration uses two control files.** The default schema is
`.norn/schema.yaml`, and a registry entry can select another schema file with
`schema_source`. The optional `.norn/config.toml` file is a generic envelope. A missing
config file supplies an empty envelope.

**A vault that declares no schema is served under the empty one.** Where a registration
names no `schema_source` and nothing stands at `.norn/schema.yaml` — `.norn` itself
included — the schema reads as the empty file: the declaration that declares nothing, which
`VaultSchema::parse` reads from no bytes. Its fingerprint is the hash of no bytes, which it
shares with every empty schema file, since the model is a pure function of the bytes and two
holders of one fingerprint hold one model. The vault attaches, derives and serves under it,
and the entry carries a `schema_absent` advisory naming the default path, which `vault
status` reports and a roll-up — `doctor`'s registry half included — names the vault for.
`init` is what writes a starter schema there. **A served default schema deleted while
attached is the same case once it is activated.** Until a reload, a recovery or a re-attach
reads it, the deletion reads as a reload pending, as an edit of the schema down to empty
bytes does: the authored schema is the empty file, which is not the declaration served. The
leg that next reads it pins the empty declaration, the deleted schema's findings go, and the
`schema_absent` advisory is reported. Whether the store ever pinned a schema does not enter
into it, since a store must equal one derived from zero over the same files ([ADR
0026](decisions/0026-a-derived-store-records-the-derivation-that-wrote-it.md)). A registered
`schema_source` that names nothing is a read refusal like any unreadable schema: the
operator named that file. The watcher covers an in-vault schema whose folder does not stand
yet at its place below the root, so a schema written there later is a control-file fact like
any other.

Attach and explicit per-vault reload are the two activation boundaries. A reload reads and
validates both files before it activates a candidate. Its fold, which runs first, derives the
watcher facts the entry holds under the active declaration, and that derivation stands
whatever the candidate turns out to be. A read or parse error refuses the reload, retains a
typed file-and-stage error, and leaves the entry as the reload's fold and its leg's end left
it, whatever state the reload was admitted at: `Ready` where nothing is left, healing with
the claim handed on where facts are, and untrusted where the end's drain met a watcher
overflow or loss, which then answers the reload in the error's place. An absent default
schema is no read error: it reads as the empty schema, so a reload after the default schema
is deleted pins the empty declaration, while a missing explicit `schema_source` stays a read
error. A schema whose
declaration this build cannot read — a later grammar version, a key the grammar does not
hold — is one of those errors: the vault is already serving a declaration it can read, and
replacing it with one nothing reads would take that away. So is a schema the store refuses
to pin without damage: the pin is one transaction, so the store goes on pinning the declaration served, and
the activation, which retired the entry's pool before it pinned, mints the pool again over
that declaration as its leg ends, with trust unbroken, unless the leg's end drain meets a
failure of its own, whose policy then applies. A pin the store refuses as damage is
no fact about the candidate: it keeps its damaged class and owes the rebuild. A successful
candidate clears that error. A dry run is admitted and run as a reload is, holding the entry while it reads, and
judges the same candidate the same way. A dry run that completes activates nothing and records
nothing about the candidate — no active fingerprint, retained error or config delivery. A
runtime failure a dry run meets — damaged derived state, a moved path order, a lost
maintainership — is a fact about the entry rather than the candidate, and gets the policy an
activation applies to it: withdrawn trust and an owed rung, or a release.

**A reload of either mode runs over an entry that serves or settles, waits behind the routine
work holding one, and refuses at once on explicit work.** An entry is reloadable where it is
`Ready` or settles a change — warming entered from `Ready` with trust unbroken and no rung
owed, the state a settling read waits on — with no release in flight and its coverage in its
own hand or out with the routine work holding its claim. Routine work is a watcher poll, a
maintenance leg, or a reconcile turn. Over a reloadable entry, a free claim gives the reload
the claim at once. **A reload displaces routine derivation that has not begun, as an apply's
admission does.** A maintenance leg or a reconcile turn that is scheduled and has not begun,
whether or not its job has been sent, gives the reload the claim in its place, where no leg at
the claim's epoch has the coverage out. The pass the maintenance leg served stays due, and the
reload's fold derives the reconcile's facts, so nothing either was scheduled for stays owed.
A poll, a maintenance leg or a reconcile turn running holds the claim, and the reload waits
for it to end; a maintenance leg or a reconcile turn a leg's end handed on, not yet running,
counts as running. Explicit work over the entry refuses the reload at once: a reload already
scheduled, waiting or running — one that displaced a scheduled leg or turn among them — a
queued or running apply, or a detach scheduled or in flight. Its answer is `vault/reload-busy`
while the entry serves or settles, whichever label it publishes, and the release's own
not-ready state once a detach has begun. Admission decides that busy answer as a refusal of
its own, not one read off the published label, because a settling entry publishes warming;
a `Ready` entry that explicit work holds is refused through the same refusal, so the two are
spelled alike. Every other entry refuses with where it stands, as the next paragraph says: an
entry a reconcile of a watcher overflow holds, whose trust is withdrawn until the rescan is
reread, answers untrusted, and so do a lost coverage and published damage; the healing that
follows the reread rescan, with trust still broken, a from-zero build, and a recovery or a
rebuild entered from untrusted answer their not-ready warming state. A reload never waits for
the entry to reach `Ready`: under an edit stream that wait would not end.

**The wait is one unit of routine work, and ends at its boundary.** While a reload waits, a
maintenance leg does not run again or hand on to another maintenance leg, a reconcile turn
hands on neither to maintenance nor to another turn, and no maintenance leg the background
scheduler would start begins. So the wait is the current poll, maintenance leg or reconcile
turn, and it adds no deadline of its own. The background turn budget bounds a maintenance leg.
A poll and a reconcile turn are bounded by the facts they took — a poll's one drain; a turn's
pending set and one drain of at most the handoff batch limit — and never by facts that arrive
after them, so an edit stream does not lengthen the wait. A turn that took a large batch, such
as a bulk edit, runs as long as deriving that batch takes; an apply queued behind the same
turn waits as long.

**At the boundary the reload is judged again, and where the entry still serves or settles it
takes the claim.** The rebuild owed for damage a read met precedes the waiting reload and
answers it with where the entry then stands. An entry that no longer serves or settles — an
overflow, a lost coverage or damage the routine work met withdrew trust, or a teardown began —
answers the reload with where it stands. Otherwise the reload takes the claim ahead of the
apply queue's head, a due detach, maintenance and another reconcile turn. Facts the routine
work left to derive go to the reload's fold rather than to a reconcile ahead of it, and so do
those a saturated last drain left with the watcher, since the fold drains again. The order among the others, and between the queue's head and a
pending reconcile, is unchanged. An apply asked while a reload waits queues behind it, a due
detach waits behind it and is scheduled where the reload releases the claim, whatever the
reload answered, and a second reload refuses as busy. A teardown, an invalidation or a
park that ends the wait answers the reload with where the entry then stands.

**A reload's first step is its fold, as an apply's first step is its intake.** It takes the
facts pending in the entry and drains the watcher once. Where any facts stand, it publishes
healing over a `Ready` entry, derives them under the active declaration as its own commit,
and records that it has derived through the position it took them at, as a reconcile turn
does. It then takes the gate again. A claim no longer standing at its epoch answers as a leg
that no longer stands; a watcher overflow or loss the fold's drain met withdraws trust as a
turn's end does — an overflow owes its rescan, and a loss gives its coverage up — and answers
the reload, dry run included, with where the entry stands; damage a read met under the claim
is published with its rebuild and answers the reload; a runtime failure the fold met is
handled as a runtime failure the reload's own steps meet, and answers `vault/reload-failed`
whose message says the fold met it, with what it met as the detail. On each of those the
candidate was not read. Only then
does the reload run its own steps over the folded store: it reads and judges the candidate,
and an activation takes it into service. A fold that finds no facts commits nothing, so over
a quiet `Ready` entry it costs one drain. Whatever the fold found, an edit made after its
drain stays with the watcher while the candidate is read, the observation gap the read
contract below accepts.
**A schema-changing reload derives the folded facts twice**, under the old declaration in its
fold and again in its derivation of the vault under the new one. That is an accepted cost of
one turn's facts: whether the schema changes is known only from the candidate, which the
reload reads after its fold.

**A reload publishes `Ready` only where nothing is left at the end of its leg.** A reload leg
ends as an apply's does: it drains the watcher once more before it publishes, so the facts
that arrived while it read the candidate or derived are taken in rather than left behind a
`Ready` publication. The fold's drain is never that last drain, so a config-only activation
and a dry run, which derive nothing after their fold, still drain at their end. The leg
publishes `Ready` where no fact is pending, its end's drain was not saturated and no rung is
owed, which is the rule every leg's end follows. Where its end's drain meets a watcher overflow or loss,
it withdraws trust as a turn's end does — an overflow owes its rescan, and a loss gives its
coverage up — and the reload, dry run included, answers with where the entry stands, though
it may have read and activated its candidate. Otherwise it leaves the entry healing, trust
unbroken, and hands the claim on as a reconcile turn's end does: to the apply queue's head
where one waits, and else to the reconcile owed, which is where facts the end's drain
delivered go. **Every reload answers its asker as its leg ends, `Ready` or healing.** A
schema-changing activation derives the whole vault under the new declaration inside its leg
and installs the new pool as that leg ends, so the facts its end's drain delivered are
ordinary pending facts, derived by ordinary reconcile turns under the new declaration, as
[ADR 0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md)
rules. Installing that pool over the store the entry kept breaks no trust, so the entry
settles across those turns as it does across any change; only a pool installed over a store
that replaced the one before starts trust again. A schema reload has no reconcile turns of its own, and its answer implies `Ready` only
where nothing was left; `vault status` reports where the entry stands. A candidate failure — a read or parse error,
a declaration this build cannot read, or a pin the store refuses without damage, including one the activation
meets after it retired the entry's pool — leaves the entry as the fold and the leg's end left
it, whatever state the reload was admitted at, and withdraws no trust of its own: the fold's
derivation stands, and the entry is `Ready` only where nothing is left. A failure after the pin
lands is no candidate failure, and neither is a pin the store refuses as damage: each keeps its
own class, and that class's policy applies — withdrawn trust and an owed rung, or a release.

**A dry run waits and folds as an activation does, and activates nothing.** Its fold commits
the derivation the reconcile it displaced would have committed, so the entry it hands back is
the one that reconcile would have left, and nothing about the candidate is recorded.

**A reload keeps the read contract, with the one gap a maintenance leg also opens.** A read
that met the change the entry was settling recorded a position no later than the fold's take,
so it answers once the fold commits, from the reader standing then. A schema-changing
activation closes that reader after its fold, and a read still waiting
answers from the pool its leg installs as it ends, since the activation has derived every
fact that read met. No poll runs while the activation derives the vault, so an edit made then
stays with the watcher until the leg's end drain: a read that first meets the entry while the
reader the activation closed is not yet replaced therefore records its position once the leg
has taken in that drain, and answers once the next intake, an ordinary reconcile turn or the
apply queue's head, has derived the drain's facts, never waiting for `Ready`. Where that drain
is saturated, the intake drains first, so the position still lies past every edit the read
met. Because a reload publishes `Ready` only where
nothing is left, no read establishes a snapshot without a change it met. A change still with
the watcher is not one a read met, though: no poll runs while the reload holds the claim, so
an edit made after the fold's drain stays with the watcher until the leg's end drain, and a
read that begins while the candidate is read and judged answers at once — under `Ready`
where the fold found nothing and committed nothing, and under the healing the fold published
where it found facts, since the facts it took are derived. So a read in that window can miss
an edit made moments before, whether or not the fold found facts. That is the observation
gap a maintenance leg opens, accepted on the same terms: it is bounded by the reload's own
leg, and the end's drain takes the edit in before the leg ends. A schema-changing activation
closes the window when it publishes warming to re-derive.

A reload of either mode that the entry is not in a state to run answers with where the entry
stands: its published demand, rendered by the one mapping `vault status` and a demand lease answer
through. An entry a registration change — `vault unregister` or `vault set` — holds answers
as held, a vault unregistered answers as unknown, and a parked entry answers in the park's
own code, not the label beneath it. That holds at admission, at a leg that no longer stands,
and for a reload the host drops without an answer, whether moved past before a worker ran it
or lost with a leg that unwound; for an unwound leg with no park, the entry stands at the
untrusted reading the unwind publishes.

**What a fallback answer says of the control files follows where the reload stopped, never the
label it reads.** A reload refused at admission, and one dropped before a leg read its
candidate — moved past before a worker ran it, or ended at its leg's start or at its fold's
retake of the gate — did not read the candidate; one superseded at that retake leaves its
fold's derivation standing. On those paths a not-ready state — unattached, or any warming
phase a reload does not run over — answers `host/entry-not-ready` with the message "this vault
is not ready to re-read its control files yet, so they were not read", and a busy answer
`vault/reload-busy` reads "this vault is already being worked over, so its control files were
not read". A fold failure answers `vault/reload-failed` with the message "this vault's reload
met a failure while it took in the change the vault held, so its control files were not read",
and what it met as the detail: the failure kinds carry no common text a fold could be named
in, and some carry no text at all. A
reload may have read its candidate, and an activation taken it into service, before its claim
is superseded or its leg unwinds: a leg reads and judges the candidate outside the gate and
looks at the claim only afterwards, and a schema-changing activation derives the vault after
it activated. There the same codes answer with messages neutral about the files: "this
vault's reload could not report its completion, and the vault is not ready yet" for
`host/entry-not-ready`, and "this vault's reload could not report its completion, and the
vault is being worked over" for `vault/reload-busy`. Each case has that one spelling. A park,
a hold, an unknown name and an untrusted entry answer in their own codes with their own
messages, which say nothing of the control files and so read true on every path. A reload is
answered with no code only by a host shutting down or whose job channel is gone.

**An attach has no such declaration to fall back on, and does not refuse.** This concerns a
declaration the build cannot read — a schema that is unreadable or does not parse as one.
An absent default schema is no such declaration: it is the empty declaration, which an
attach derives under, as the paragraph on a vault that declares no schema says. An attach
over an unreadable declaration acquires the maintainer lock, watcher coverage and the store, pins nothing, derives nothing, and
the entry publishes `Untrusted` naming the cause — so the vault is observable and the
status seam can explain it, where a refused attach would hide it and a derivation under an
empty model would answer confidently wrong questions about every document. The entry owes
a recovery from there; a client's demand after the schema is corrected, or a read's once the
watcher has reported the correction, re-reads it and returns the vault to service.

The host dispatches the vault identity and each registered engine's optional config
section. A candidate's config is dispatched once, by the leg that makes the candidate active
over a pinned declaration. A recovery or reload whose store owes a rebuild holds its
candidate unpinned beside the controls it serves under, whose fingerprints the entry goes on
reporting as active, and the rebuild takes the candidate into service and dispatches the
config after it pins the declaration. A
declaration this build cannot read is never pinned, and its config is not dispatched. The
receiving engine owns the section after dispatch. The parser ignores unknown top-level keys.
The host silently ignores engine sections that have no registered receiver.

The schema fingerprint alone decides whether Lane 1 re-derives under a new declaration. A
config-only activation adds no re-derivation beyond its fold's derivation of the facts the
entry held, and leaves the entry as that fold and its leg's end left it: `Ready` where nothing
is left. A schema change enters `Warming`, pins the new schema,
and completes the current full-heal path before the reload returns. A later Lane 1 error
makes the vault `Untrusted`. The reload does not restore an earlier candidate.

Watcher facts for both control files are discarded before they reach the lifecycle. They do
not read, validate, activate, or record control-file drift. The one exception is an attachment
whose declaration withholds trust: it has no active declaration to replace, and a changed
control file is the change that can heal it, so there a control-file fact — or a rescan of
the schema source, which the watcher reports where the folder a vault schema outside the
vault sits in is replaced — reaches the lifecycle as a schema fact. A reconcile holds that fact inert; what it moves is the entry's
position in its fact stream, which is what makes the recovery owed to a read's demand again. An internal query computes drift
on demand by fingerprinting the authored files without parsing them. It reports current,
reload pending, or unreadable relative to the active fingerprints.

A service restart leaves every vault `Unattached`. The first demand reads the current
control files through the normal attach path. The host does not persist an accepted config
candidate.

The schema fingerprint is the invalidation key for schema-dependent derived tables. A re-pin
discards schema-keyed rows and names no paths, so a vault-wide walk records them again. The
one exception is a document row's admitting count, which the pin leaves standing and the walk
derives again in place (its declaration is below). That
walk is hash-authoritative for the *content* half, and the pin's own generation is what
reaches a row whose content never drifted: **a row stamped at or below the generation the
standing pin was taken at owes its judgment again**, so a document whose bytes have not
moved since a schema edit is derived under the schema standing now. The walk pays that
under every schema, whatever it declares: a re-pin discards every link-health finding in the
vault, and the changeset that writes a document is what re-decides the links it holds, so
each row below the pin is derived again for its links' findings to stand again.
[ADR 0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md) rules only the pin's
obligation to re-decide every link and the cost floor of doing so — every link re-decided,
chunked as a heal is, with no document read again — and leaves the mechanism open. A pin
re-decision that files the findings with no document derived again would meet that floor
and is not built; the complete from-zero judgment provides a reusable routine,
but a pin reusing it must answer reader visibility itself. With it, the
walk would pay only where the schema states something a document is judged or derived
against — a tag vocabulary that reports, a declared field, whose type and shape every
document's values are judged against and whose typed order a type not ordered as its text
fills, or a schema rule. **The walk's rule work is declared in the schema's parameters.**
It is the sum over the documents the walk derives of each one's judgment, which reads that
document and the schema alone and grows with the rule count, the terms each selector holds,
the constraints and closed-set members the selecting rules state, the encoded bytes of the
selector values and constraint entries it reads, and the characters of the globs a path is
matched against — beside one placement walk per set of placement rules a misplaced
document is selected by, each under the allowed-paths ceiling. No statement counter
sees that work, so the judge tallies it as logical counts the host's account folds per job,
and the counter lane holds each to its parameter: one document costs the same at two vault
sizes, and each parameter varied alone moves its counts in proportion and no other. The rule
defaults' capture count and defaulted fields are parameters of the defaults fixpoint, which
every creation runs at planning — `new` by a rule, inbox capture and `new` at a bare path —
and derivation, so the walk, does not: one created document's fixpoint costs at most one more
round than the fields the rules default, each round and the settled re-check matching every
rule once against the frontmatter composed so far, and binding each capture-reading rule's
`match.path` once. The same logical counters count it, folded into the account of the job
that plans the creation: the rules evaluated and selected and the selector terms, bytes and
glob characters that matching reads, the rounds, the fields filled and the paths bound; the
counter lane holds the fields filled to the defaulted fields and the paths bound to the
capture count, each moving no other count. Beside
that, a row whose own defect implies a **document-scoped** finding that is not standing
beside it is read again: the row records the defect, the walk asks whether a finding of the
kinds that defect implies stands, and restores it where none does. A finding of another kind
at the same path is not that finding, and does not stand in for it.

**A changeset and the findings its act derived are one transaction.** The act that writes a
document's row is the act that concluded what is wrong with it, so the two commit together
and a killed process loses neither: there is no state in which a row says a document is
degraded and nothing says how. A producer whose act writes no document row records through
the store's separate finding door.

The **`#tag` facet** is the first derived state keyed that way. Its declaration under [ADR
0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md): its inputs are a document's
stored tag rows and the vault's schema content model; derivation is deterministic, one
finding per distinct tag the declared vocabulary does not admit; it is maintained
inside the document's own changeset; and its invalidation key is the vault schema
fingerprint. Tag rows themselves stay schema-independent parse facts — what a document says
is not what the vault declares about it — so a schema edit re-derives the judgment and never
the facts.

**Rule findings** are the second. Their declaration under [ADR
0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md): their inputs are a document's
path, its frontmatter value tree and the vault's schema content model — the declared
fields' types and shapes, and the schema rules — matched under the store's recorded path
order; derivation is deterministic, one pure function of the three ([ADR
0035](decisions/0035-a-schema-rule-selects-documents-by-their-frontmatter.md)) filing one
finding per path, field, constraint kind and offending value, a list judged element by
element and an offending value told apart by its equality key, as a closed set compares it,
so one value written several ways is one finding; they are maintained inside the document's own changeset, so a re-derivation of
the document's bytes discards and re-judges them as it does the tag facet's; and their
invalidation key is the vault schema fingerprint. A finding cites every rule contributing
to the constraint it breaches, through the rule set the store holds once per fingerprint,
at the highest of their severities; a type or shape mismatch is judged against the field
declarations, cites no rule and is a warning. A finding naming a value carries its head,
length and hash: a scalar or one list element as its field row holds it, at the spelling
written first, and a list or a map as its canonical JSON; a null is no value and names none. A document whose frontmatter block nothing read is judged
against nothing, since its fields are unknown rather than absent; its unread block's
finding stands instead. Judgment reads no other document, so no change elsewhere moves a
rule finding. The write gate judges a plan's results by the same judgment, comparing each
finding by its identity: its kind, field, offending value and the combined constraint it
breaches, that constraint compared by value — a closed set's intersection by equality key,
the smallest length limit, that the field is required or forbidden, the constraints in
conflict, each placement rule's allowed paths as a set — and never by the rules stating
it, so a second rule stating a constraint a document already breaches leaves the finding
one identity though it cites both. A forbidden field, a shape mismatch and a conflict over
a field are one finding per field, and the whole value each names is its offending value,
told apart by its spelling: a write swapping one such value for another introduces a
violation, and a forbidden field gone from a value to null is another identity, since a null
names no value.

**A tag is compared under the tag fold.** Two tag names are one tag when their folds are
equal. The fold lowercases each character alone, with no locale, where its lowercase is exactly
one character, and keeps it as written otherwise: `#Work` and `#work` are one tag, and so are
`#Über` and `#über`, while an accent stays part of its letter, so `#café` is not `#cafe`. No
neighbour is read, so `Σ` always folds to `σ`, `İ` keeps its own identity, and a tag pattern's
literal characters fold as a tag's do beside any wildcard. The fold covers the whole nested
name, and a body tag and a frontmatter `tags` entry are folded alike. It is a tag's own fold, distinct from the ASCII path fold, and the same on every root.
Every comparison of two tags reads it: a declared name and a tag pattern in the facet, a
find's or a count's tag part, and a count's tag grouping. The syntax layer keeps a tag as
written, and a tag row stores the written name beside its fold, computed at the write, so the
index a tag part seeks is over the fold. A report that shows one tag spelled several ways
shows the spelling written first among the rows it reads: a count's tag label among its
tally's documents, in the answer order — the document path with its ASCII case folded, then its
bytes as the tie-break, then the tag's position in the file — and an undeclared-tag finding
within its document, by position in the file. A document's frontmatter tags stand before its
body tags. Two declared names that fold to one are one declaration, and so are two tag
patterns, each held at the spelling the schema writes first.

The **field projection** is the pillar a find's predicates and field orders read. **Three
projections share its one table**, each declared under [ADR
0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md). The presence and value rows:
their input is the document's canonical frontmatter projection; derivation is
deterministic, one pure function from the projection to a presence row per key and a value
row per scalar or list element, including a map or nested list in a list; they are
maintained inside the document's own changeset; and their invalidation key is the
document's content hash, because they are written with the document's changeset and
rewritten whenever the document is. Each value row records its parsed `value_type`:
`string`, `integer`, `real`, `boolean`, `null`, `map` or `sequence`, indexed by
`(key, value_type, document)` on `document_fields_value_type`. A top-level map carries
only its presence row. The typed column, its least-value marker and, beside a typed
date, whether the date stated an offset from UTC:
their inputs are the value rows and the vault's schema content model; derivation is
deterministic, one pure function from a value and its key's declared type; they are
maintained inside the document's changeset beside the value they type; and their
invalidation key is the standing schema pin held in `meta`. **The typed column joins what a
re-pin discards**: the pin's own transaction clears every typed value, its least-value
marker and its offset spelling beside the findings it discards, and the walk that follows
refills them. That is safe because a schema reload publishes `Warming` in its `Healing` phase
at its activation and retires the entry's pool until its leg ends, and that walk is the activation's own heal of the
whole vault, which converges inside the leg before it installs another pool, so no read
observes a column the walk has half refilled. An activation that fails after its re-pin
withdraws trust and owes the recovery or the rebuild before any pool it leaves stands, so no read is served
from that column either. A re-pin the store refuses clears nothing, so any pool its leg mints
again reads the column whole.
The fold, the tag a value row names under a tag key — the `tags` carrier, declared or not,
or a key declared `tags` — its `#` marker dropped and the tag fold applied, or the link a
value row is under a key declared `link`, its alias dropped, read by the schema's link
reading, which the host hands the store in the field declaration and the store applies: its inputs are the value rows and, for a key other than the
carrier, the declared field types; derivation is deterministic, one pure function from a
value and whether its key folds; it is maintained inside the document's changeset beside the
value it folds; and its invalidation key is the document's content hash for the carrier, a
tag key under every schema, and the standing schema pin for a declared tag or link key,
whose folds the pin's own transaction clears beside the typed column for the walk to
refill. **The pin is the key at both ends**: the
declaration the host hands the store names the fingerprint it was read from, an increment
refuses typed values, and a declared tag or link key's folds, derived under any other than the one
pinned in its own transaction, and refuses a declaration read under any other
to judge its link health by, and every read builder refuses a declaration
its snapshot does not pin.

The **admitting count** is the one column of a document row the declaration shapes: the
fewest segments a link target spells that keeps the document in its ambiguity class. Its
declaration under [ADR 0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md): its inputs
are the document's path and the pinned ambiguity-ignore set, matched under the store's
order; derivation is deterministic, one pure function of the two; it is maintained inside
the document's own changeset, computed under the declaration that changeset is judged under;
and its invalidation key is the standing schema pin. **A re-pin does not discard it**: the
pin's transaction leaves the column standing, and the heal that follows converges it by
deriving every row below the pin again, so until that heal reaches a row, the row holds the
count the old ignore set gave it. No read observes that window, because a schema reload
retires the entry's pool until its leg ends, and the heal converges inside that leg; an
activation that fails before it converges withdraws trust, which refuses every read. A re-decision inside the heal's own
changesets may read an old count, but a row whose admitting count the new set moves is not
an in-place rewrite, so the changeset that writes it re-decides every link its class and
path reach; the last such changeset in a class runs after every member is derived under the
new set, and a member whose count stands moved nothing a link reads.

**Exclusion is a membership boundary**: an excluded place holds no rows, and any row
standing under an excluded root is pruned by the next leg that ranges over that root —
the heal that walks it, or an increment a dirty path inside it reaches. An increment
takes the excluded root whole rather than the path that reached it, once per root, so
one dirty path inside a churning excluded tree converges the same rows a thousand do. A finding
whose path left the vault is outside what the walk files again, and is what the walk's own
subject-axis prune takes: the place is inside the scope it enumerated, and nothing it read
renders onto it.

**Mutation — everything is a plan.**

```mermaid
sequenceDiagram
  participant C as norn-client
  participant S as norn-serve
  participant H as norn-host
  participant W as worker (applier)
  participant F as vault files (via norn-fs)
  participant D as SQLite (via norn-store)
  C->>S: HTTP (hello verified, then bearer; protocol shape)
  S->>H: verb params (wire)
  Note over H: a preview resolves operations on one snapshot, judges the plan as the applier does, answers, and writes nothing
  H->>W: apply: operations or a resolved plan, queued on the entry's claim (admission returns PendingApply)
  W->>D: intake: derive the facts delivered by then; one snapshot inside the claim
  W->>W: resolve operations → one transition per file (before-state, after-state), conditions read
  W->>F: check and stage every target: states, conditions, schema, shadow (protocol owned by norn-fs)
  Note over W,F: any refusal → nothing published; refuse-and-refresh (fresh resolved plan and forecast)
  W->>F: publish creates, then replacements, then removals, each verified again
  W->>D: write-through increment: one changeset for an uninterrupted apply, scoped to blast radius
  Note over W,D: mark-invariant — the same counters under either mark
  W-->>H: outcome
  H-->>S: report (wire)
  S-->>C: HTTP response
```

A write verb compiles to a plan of its operations, one per change or edit it names, and enters
the one `apply` path: `Host::set` (frontmatter changes to a path or a `where` target),
`Host::edit` (section, body and text edits to one document), `Host::new_document` (a document
created at a path, its folders made, or by a creation rule or into the inbox, which compiles to
a `create_by_rule`), `Host::move_path` (`move`: a document or every document a folder holds,
with the link cascade that follows), `Host::delete` (one document, the links naming it
forbidden, rewritten or left broken) and `Host::rewrite_wikilink` (every wikilink naming one
document, or every broken one naming one place, retargeted to another) each compile their
request to an authored plan and answer through `Host::apply`, with the same `PendingApply` and
report, so a verb previews and applies exactly as its operations sent as a plan do.
`Host::repair` is the one write verb that plans from findings rather than from a request's own
changes, described below. `Host::init` writes a starter schema for a registered vault that
declares none, through the same seam: a registration naming a `schema_source`, inside the vault
or out, is answered `schema_elsewhere` with the source and nothing planned, and a schema
standing at `.norn/schema.yaml` is answered `already_set_up`, both before the vault's fields
are read. Otherwise the starter — `version: 1` and one comment per field the vault's documents
carry, with how many carry it and the shapes its values take, read through the describe and
count builders in process on one held snapshot — is previewed as one `write_control_file`. The
starter is a pure function of the observed keys, so two previews of an unchanged vault write
the same bytes. The plan pins the registration whose hold supplied the observed fields, even
for a name selection. A direct apply plans the starter within the one call and sends its own
resolved plan to the applier. An optional `expected` carries a complete resolved plan as a
precondition in either mode: the host plans the starter again only to compare the whole plan,
then sends the supplied plan itself. A stale registration returns
`host/registration-changed`, another root identity `vault/root-changed`, and any other
difference, such as a starter whose observed fields changed, `request/plan-invalid`
(`not_init`). A schema another writer creates between that planning and the apply refuses it
by create exclusivity, and `init` answers `already_set_up` rather than a fresh plan that would
replace that schema; a schema standing before a confirmation is answered the same way. Once the
write lands, `init` reloads the vault as `vault reload` does, since the watcher's control-file
facts are discarded and init is the caller's explicit act on the schema; a reload that refuses
is answered beside the landing, so the caller still learns the write landed. The starter
declares nothing, so the findings after the reload are those the vault holds under the empty
declaration; where a served schema was deleted while attached, init's reload is what activates
that deletion, and the deleted schema's findings go. Init costs every page of the describe
builder's observed-field facets plus one count per observed key, on one held snapshot, and then
the reload's re-pin: the starter's fingerprint is not the empty schema's, so the schema-keyed
rows are discarded and the whole vault is walked again. Unlike the other write verbs,
`Host::init` answers synchronously rather than with a `PendingApply`, and a vault whose
standing schema cannot be read answers the entry's untrusted refusal. **Initializing a vault
runs its first build in the foreground** ([ADR
0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md)): past the `schema_elsewhere`
answer, `init` demands the vault and waits, with no bound, until it is `Ready`, holding that
demand until it answers, so a vault nothing has attached runs its from-zero build inside the
call rather than refusing as still indexing. A build that ends short of `Ready` — a failure of
the vault as a whole published as the entry's trust, a park, the entry taken out of service or
the host coming down — is what `init` answers, read as a read refusal reads it, and the
registration stands; an unreadable document or directory never ends it (ADR 0046). `Ready`
wakes the wait at once; a build that ends short of it is found by re-reading the entry every
50 ms, since an entry warming and then untrusted refuses reads throughout and moves nothing a
waiter is woken by. **`repair` plans a batch
of findings into one resolved plan.** `Host::repair` reads the next batch of the findings its
request selects — validate's predicates, kinds, severity and rule — as whole documents in path
order (the builder's repair batch), under one read hold. `limit` is a soft target, and a batch
is never cut inside a document, so the limit bounds neither the findings a batch consumes nor
its plan. Two batch parameters are declared beside it: the selected findings of the batch's
boundary document, which the batch carries whole, so one document holding more than the host's
page ceiling makes a batch past that ceiling; and the provenance block's bytes, which grow with
the decision data of the findings it skips. A route is priced as a move is, by the links its
cascade touches. The same hold plans the batch's findings into operations, resolves them on its
snapshot as a preview does, and judges the resolved plan by the applier's own preview judgment,
once: a preview answers that judgment on the hold, as a preview of the same resolved plan sent
to `Host::apply` answers it, and an apply gives the hold back and enters `Host::apply` with the
resolved plan, so the applier judges and writes a repair as it does any plan and is not told it
is one. A selected finding has a declared fix where a rule the composed document's judgment
cites declares one for it. A `field/required-missing` finding fills from the default the rules
requiring the field declare, filled from the rule's own captures and the plan's one clock
reading: one `set_frontmatter`. Candidates agree only as one written value, and a repair fills
that one field and cascades no default. A `field/not-one-of` finding is replaced by the member
a rule's synonym maps its offending value to, compared by the field's typed equality, and
written as the schema wrote the member: rules whose members agree by that equality but are
spelled differently write the member as the first of them in rule name order spells it; a list
field's offending elements are fixed one by one into one `set_frontmatter` of the whole list,
each replacing every occurrence of its value, and an element whose fix is skipped stands. A
`field/forbidden` finding is removed (`remove_frontmatter`) or renamed (a `set_frontmatter` of
the new field to the old one's whole value, then a `remove_frontmatter` of the old field
requiring it) as a rule declares. Each operation is numbered `repair-1`, `repair-2` and on in
plan order and cited at the confidence of its fix with the findings it fixes, and one writing a
clock-filled value notes that it is the repair's time. **Derived fixes are built-in answers
provably unique from the document, the declaration and the vault, made at the `derived`
confidence.** A `field/shape-mismatch` finding is wrapped or unwrapped: a field declared a list
holding a scalar is set to the one-item list of that scalar, its YAML type kept, and a field
declared single holding a one-item list is set to its item; a list of any other length under
single has no derived fix. A `field/type-mismatch` finding on a `boolean` field, for an element
that is a string whose trimmed text lower-cases to exactly `true` or `false`, is written as the
YAML boolean. A `field/not-one-of` finding on a field whose values compare as text, every
element it names a string (a YAML boolean or number is never re-typed), is replaced by the one
member of the combined closed set that folds equal to the offending value, a fold being Unicode
lower case, the ends trimmed and each internal run of white space collapsed to one space:
members that fold equal tie, and a word join or split (`inprogress` for `in progress`) is not a
fold. A fold never re-cases a wikilink, with no guard needed: a closed set holds no wikilink
(the schema refuses one at load), and the fold keeps whether a text holds one, so a value that
folds equal to a member holds none. A list's boolean or closed-set elements are fixed one by
one into the same single `set_frontmatter` of the whole list as its synonyms are. Every derived
fix is composed and judged on the composed state as a declared one is, so a wrap that brings in
required fields is `brings_in_required_fields`. A plain wrap or unwrap the judge admits stands
alone. **A wrap or unwrap the judge refuses follows one composition table.** The composed value
is always built with the field's own element fixes for the violations the reshape exposes —
boolean case, a closed-set synonym, fold or closest member, or a bare value made a link — and
judged afresh as one `set_frontmatter` from the state the shape fix composes onto, whatever
refused the plain reshape. A composed value the judge admits is the fix: it cites the shape
finding at the weaker confidence of the shape and every element fix, carrying the element
fixes' notes, and one below the threshold is `below_threshold` with the combined operation as
`proposed`. A composed value the judge refuses, or one that cannot be built because an exposed
element has no answer or its fix skips, reports the first reason that applies:
`brings_in_required_fields` where the change brings in required fields, naming those its own
value brings in; then `judge_would_refuse` where it introduces any violation beyond its exposed
elements' findings, a refused composed value carried as the candidate; then the exposed
element's own skip with its reason and decision data — `ambiguous_link` with its documents,
`no_declared_fix` with its note where it has one, a tie with its candidates, or an excluded
class with its note. Where the composed value cannot be built, the change those reasons are
read from is the plain reshape. The skip keeps the shape finding's id and value. A composed
value the respell veto refuses is `judge_would_refuse`, and a reshape whose exposed element
cannot be matched in the reshaped value keeps the plain reshape's refusal. An exposed
link-field type mismatch composes in the link phase with its respell veto, after the batch's
routes settle; a plain link wrap or unwrap the judge admits keeps its place in finding order.
**Four deterministic families propose at `suggested` confidence.** The broken-link similarity
suggestion is stated with move-following below; the other three are these. A missing heading
anchor on a link resolving to one document takes the unique best heading at Jaccard score at
least 0.50 over padded trigrams, comparing the anchor as the link reads it and heading text
under the similarity NFC and lowercase fold; duplicate best texts tie. A Markdown anchor is scored
percent-decoded and rewritten by its exact written fragment. Indexed headings are read by one
document range seek, without its body, and `rewrite_anchor` writes heading text for a wikilink
or the stored slug for a Markdown link, an anchor-only link naming its own holder included. The
operation carries an author `content_hash` condition on the target with the snapshot's recorded
hash, so changing that heading refuses apply and the fresh plan keeps the evidence on the
unresolved operation. Evidence from a broken target cannot support a fix: repair skips it
with `SkipReason::UnreadableTarget` (`unreadable_target`) and continues the rest of the
plan. A path failure while the planner reads a source document becomes `Before::Unread`.
An unreadable destination is taken: that route skips as `DestinationTaken`, and independent
fixes proceed. Neither path failure aborts the repair. The applier's before-state check still refuses writing the broken path.
Preview and apply of an already-resolved plan keep `vault/write-failed` when a target file
cannot be read; path classification does not change their refusal codes.
Block references and headings whose syntax's written form is empty or starts with `^` have no such suggestion. A target whose body the batch changes with
`rewrite_tag`, its holder included, is not scored from its snapshot headings; a below-threshold
tag proposal excludes it too. Each holder matches anchor rows through one map of written
targets and offsets, reads each distinct target's headings once and builds each heading's
trigram set once. Anchor edits pass the ordinary judge: introducing required fields skips as
`brings_in_required_fields`, before any other `judge_would_refuse` refusal. A string value of a
text-compared `one_of` field with no declared candidate and no derived fold match takes the
uniquely nearest combined member by optimal string alignment under the derived fold plus NFC. A
member of n folded characters admits at most max(1, n / 4) edits, with integer floor; equal
best distances tie. It joins the field's one `set_frontmatter`, as derived element replacements
do. An undeclared tag takes the unique literal declared tag exactly one OSA edit away under the
whole-name tag fold, `/` included; names below three folded characters take no part, and
patterns are not enumerated. `rewrite_tag` preserves the occurrence's marker convention and
passes the document's ordinary judge; introducing required fields skips as
`brings_in_required_fields`, before any other `judge_would_refuse` refusal. Every suggestion
carries its score as note text on its citation or below-threshold skip, and below the threshold
it carries the operation admitting suggestions would write. The read account counts closed-set
members compared, declared tags compared and heading rows returned; these follow their
candidates, not the size of the vault. It also counts whole-document suggestion compositions. A
holder's anchor proposals compose in one name batch, and its tag proposals in another, each
matching the original document with one parse, one read-back proof and one ordinary judgment.
Scan refusals belong to their respelling. A refused proof or judgment searches halves over the
same starting state for individually refused fixes, each taking its own reason. The survivors
compose again as one batch over that state, so names never chain. A refused set with no
individual refusal is refused whole with the set's reason. With no refusals the whole-document
passes are constant. Every tag fix is checked to no longer hold its own finding after the
composed judgment. **The threshold and precedence decide among the fixes of a finding.** Every
candidate fix at or above the request's threshold (default `derived`, admitting `declared` and
`derived`) is pooled for a finding and the strongest level present decides. A derived or
suggested fix the threshold does not admit is skipped as `below_threshold` with the finding's
value and `proposed`, the operation lowering the threshold writes for it, in preview and apply
alike. One composition decides it: its document is composed again at the proposed fix's
confidence level, where the batch's routes as the request's threshold settles them leave it, so
each below-threshold element of a list proposes the one write of the field every admitted
element composes into, and a fix that lowered composition refuses skips with the lowered
composition's reason; a fix the judge refuses where the document stands skips with the judge's
reason first. A declared fix counts even where it fails the combined constraint or the judge:
it blocks the derived answer, and the finding skips with every candidate, the derived answer
among them. Where a declared fix is made and the derived answer differs, the citation notes the
derived answer. A `field/type-mismatch` finding that no derived fix answers on a `date`,
`number` or `boolean` field is `excluded_class`, its note naming the class: date reformatting
and number or yes/no coercion are fixes a repair never makes. Any other unfixed type mismatch
is `no_declared_fix`. **A bare value is made a link where it resolves to one document at the
plan's after-state.** A `field/type-mismatch` finding on a field declared `link`, for an
element that is a string such that `[[value]]` reads back as exactly one plain wikilink
(non-empty, no surrounding white space, no `#` fragment, `|` alias, bracket or line break),
every element of the field the finding names being a string (a YAML number, boolean or null is
never linked, nor a string sharing its text, which the finding names with it; a date is a
string in the value model, so a bare date naming one document, a daily note say, is linked), is
written as `[[value]]` where that link resolves to exactly one document; any other value is
`no_declared_fix`, and a repair never respells a value to make it qualify. The answer rests on
the batch's settled routes (a route moves its target, and a path-qualified address can break or
gain a competitor), so it is the one exception to finding order: a document's link fixes
compose last, after its other fixes and at its route's destination, once every route of the
batch is settled (after the respell check and the destination claims); a link fix that would
bring its holder under a rule reading by value a link a settled route's cascade may respell — a
rule selecting by the link it writes, say — is `judge_would_refuse`, its note naming the field
and the move, and the route stands. Each is resolved over the plan the settled routes make, as
the moves of that plan, through the one index probe the applier makes again of an address
resolution, so what the planner records is by construction what the applier computes. One
document: the link is written, a derived fix. Several documents: `ambiguous_link` with the head
of the candidates; none: `no_declared_fix`, the note saying the link would resolve to no
document. **An unquoted frontmatter wikilink on a field declared `link` is written as the link
it spells.** Obsidian's frontmatter link is a quoted string. YAML reads `[[s]]` as `[["s"]]`, a
one-item list holding a one-string list, and only that exact value is answered where `[[s]]`
reads as one wikilink spanning the whole text. A non-list link field holding that whole value
is set to `"[[s]]"`; on a list-shaped link field each element of that value is replaced in the
one write of the field, leaving its other elements alone. Flow `ups: [[[a]], [[b]]]` and
block-list items `- [[a]]` both write link strings. On a list-shaped link field, any other
nested element, including the one-string list `["s"]` in `ups: [[s]]`, `ups: [[a], [b]]` or
block-list items `- [s]`, stays a finding with `no_declared_fix`. This fix answers no field of
another type. The fix is derived whether the link resolves to one document, several or none,
and records that resolution as every written link's is. **A fix that writes a link value
records what the link resolves to.** For every wikilink a fix's `set_frontmatter` writes — a
bare value made a link, an unquoted wikilink written as its link string, and as well a wrap, an
unwrap, a default or a rename whose value is, or whose elements are, a wikilink (a closed set
holds none, so no fold or synonym writes one) — the plan records an address resolution
condition: the holder at its after-state path, the wikilink, the address written, and what it
resolves to at the after-state (one document, several, or none), one condition per holder and
address however many fixes write it. It rides the resolved plan in preview and apply alike and
is checked at the after-state, so a target deleted, or a competitor of the same stem created,
between preview and apply refuses the plan, and a refused plan's fresh plan carries the
condition as recorded. A move-following or similarity fix also records the replaced address, so
recreating the old target between preview and apply refuses the plan. Every link the batch's
fixes write is resolved in one judgment of the link index over the settled routes, and the
heads of those naming several in one more, so the cost follows the links written and the
routes, never their product, and a batch writing no link reads nothing for it. **A broken link
follows a recorded move where the answer is unique.** A selected `link/broken` finding's stored
link is read against tombstones: a suffix-addressed link of either family by its suffix, a
`./`, `../` or `/` link of either family by the exact path it names from its holder, and a
`vault://` link of either family by both root paths its name can reduce to. The deaths are pooled, distinct by path and in path order, naming at
most the first two. Quarantine tombstones are excluded, and ambiguity-ignore does not narrow
this read. Exactly one tombstone with a recorded content hash and exactly one live document
holding that hash gives a derived fix. No tombstone, or an address to which no read applies,
leaves the finding to the similarity suggestion below, which keeps `no_declared_fix` where no
stem reaches its cutoff. Two tombstones, no recorded hash, no live holder or two live holders
skip with the move-following reasons below. Each read stops at two. The followed document need
not lie within the repair's selection.

The fix is one `rewrite_link` per holder, syntax and old address, citing every selected
broken finding it answers at `derived`. It respells every matching link, preserving the
anchor, title and embed marker. The holder is named where the batch's settled routes leave
it. Its bytes are read once through the planning view, and the rewrite composes after its
other fixes, judged at every addition. Below the threshold it is `below_threshold` carrying
the proposed operation. The spelling uses the cascade's shared rule: candidate spellings
keep the authored style, and the first resolving uniquely to the destination wins. All
candidates of all followed links and their replaced addresses are probed in one judgment
over the settled routes. No candidate reaching the destination uniquely, or a text-layer
`RewriteSkip`, is `link_not_rewritable` with that reason in its note.
A followed document a route of the same batch moves is spelled toward where the route lands
it, and its hash is then guarded by that move's own content condition.

The operation carries the followed document's recorded hash as an author condition, lifted
to a plan condition where the plan does not write that document. Both the written and the
replaced address carry an `address_resolution` condition, recorded by the same batched
`resolved_addresses` probe the applier repeats. The written address is keyed where the
holder lands and names the followed document. The replaced address is keyed where the
finding read it and records its after-state resolution, normally none, even when a route
moves the holder away. Changing the followed bytes or recreating the old target between
preview and apply refuses the plan.
A refusal's fresh plan keeps the hash with its operation, leaving that operation unresolved
where the hash changed.

**A resolving `link/vault-scheme` finding has a derived rooted repair.** Its unique target
is named in the same family with `/`, preserving `.md`, aliases, anchors, embeds, angle
brackets and escaping. The candidate is probed through the shared resolver over settled
routes before composition; a candidate not naming that single target, or a text refusal,
skips as `link_not_rewritable` with its reason. Both old and new addresses carry resolution
conditions. No content hash is inferred for this fix, since it depends on the target's name.
Every Markdown rewrite, authored or generated, is encoded in each occurrence's delimiters.
An authored `rewrite_link` is advised, never refused, on what it resolves to.

**Move-following has five declared limits.** A rebuild retains no tombstones to follow.
The death prune keeps a death for a link only while that link is broken
([ADR 0052](decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md)): a link that breaks after the deaths its reads would return were removed,
while it was healthy or ambiguous, finds fewer deaths or none, and with none it falls back to
a similarity suggestion. A link whose holder is withdrawn for a time, unreadable, quarantined
or ignored, keeps no death meanwhile, so when its holder returns its move may not be
followable. A path-addressed link whose target lies beneath an unreadable-directory mark is
unjudged while the mark stands, so it holds no broken finding and keeps no death; when the
mark ends it is broken again with nothing to follow. A norn move whose cascade rewrote the moved document's own links changed its
hash, so no live document may hold the tombstone's recorded bytes; that follow skips as
`no_holder`. The death prune opens no window of its own: for a link that stays broken, its
reads return the same deaths whether or not a pass ran, so a `several_tombstones` skip lasts
exactly as long as it would with every death kept. The death prune's removal has one
declared limit of its own: under sustained bulk refiling of broken findings, each removing
unit's catch-up on the findings filed since its marking cursor can take its whole allowance,
so deaths accumulate while those writes continue and drain after them; removal never skips
the catch-up, which keeps move-following identical before and after each unit.

**A broken link without a tombstone suggests its most similar leaf stem.** The query removes
the protocol prefix, takes the last `/` segment, percent-decodes it for Markdown and drops the
document extension in any ASCII case. A segment whose decoding fails stays as written. The
stored address already excludes the anchor. Similarity folds stems to NFC and applies
per-character lowercase, then takes distinct trigrams padded with two leading spaces and one
trailing space. Similarity uses its own per-character lowercase fold; resolution uses Unicode default
lowercasing of NFC text ([ADR
0039](decisions/0039-an-unquoted-frontmatter-wikilink-is-the-link-it-spells.md)). Jaccard is
the shared trigram count divided by the union count, with a fixed cutoff of 0.5. Scores are
compared exactly by integer cross-multiplication. A candidate below the cutoff is never
proposed. A query needs at least three folded Unicode scalars; shorter queries skip `too_short`
without reading the index.

For T query trigrams, k = ceil(T/2) is the least shared count implied by the cutoff.
The read probes every trigram's rarity with at most cap+1 rows, then reads full postings
for the T-k+1 rarest. With cap 256, rarity rows are bounded by T*(cap+1) and postings rows
by (T-k+1)*cap. A needed trigram past that cap skips `too_common`, naming the trigram
and cap. Both skips carry the query stem as their value. Every query reaching the index
is counted on the host's similarity read account, including too-common answers. Each
distinct query stem is read once per plan.
The finding's own holder is excluded from the candidates before scoring, so no suggestion
writes a link naming its own document. Exclusion is per finding, after the shared retrieval.

The single best candidate proposes one `rewrite_link` at `suggested`, through the same
spelling and composition as a follow. Its citation notes `similarity 0.71 (trigram,
cutoff 0.50)`, with the actual score to two decimals. Below the request's threshold,
derived by default, it skips `below_threshold` carrying that operation and score note.
Equal best scores skip `tie`, carrying the tied documents in path order, each named by
its minimal disambiguating suffix under the schema's ambiguity-ignore rule, with
`tie at similarity 0.60 (trigram, cutoff 0.50)` and the actual
score. A route of the batch moves a candidate's spelling toward where it lands.
Both written and replaced addresses carry the same conditions as a follow; the suggestion
carries no content-hash author condition on its candidate.

Move-following outranks similarity: a unique follow never consults it, even where composition
later skips that follow. A tombstone is knowledge that the target was deleted, so
`several_tombstones`, `no_recorded_hash`, `no_holder` or `several_holders` stands with its
move-following note alone, and the link stays broken. A later repair without that tombstone may
suggest a similar target. With no tombstone, a similarity skip stands on its own.

**A `document/misplaced` finding is moved along its rules' route.** The placement rules its
finding cites each propose their `allowed_paths` route, filled as a default is — the rule's own
captures where the document stands and the plan's one clock reading — with the document's file
name after it, as a document made there is spelled, each folder above it that stands spelled as
its parent lists it. Candidates agree as one place under the root's case rule. The route
composes first: one `move_document`, judged where the document lands by the applier's one judge
against its before-state, so `match.path`, `exclude.path` and `allowed_paths` read the
destination; then the document's other fixes compose after it there, addressed at the
destination, so a route out of a rule's area drops that rule's selected findings. The
document's fixes are composed where it stands too, and a route skipped later leaves the
document with those. A misplaced finding no rule its row's rule set cites routes is
`no_declared_fix`, decided from the batch's rule sets, so the document is not read for it. **A
route's link cascade is judged by construction.** The move carries the cascade the one planner
generates for any move, written by the plan's one resolution: every link the text layer can
respell is rewritten, and every other is listed on the forecast with the reason a Layer 4
move's forecast gives it, so an unrespellable link never holds a route back. That holds however
many links a route leaves broken: a holder whose frontmatter block stands near the 16 KiB bound
the text layer reads may take only some of its respellings before the block would pass the
bound, and every link past that point is left as written, broken once its document moves, and
advised on — a repair moving 888 documents a hub lists in a frontmatter block that close to the
bound respells 22 of its links and leaves 866 broken. The cascade rewrites documents no
judgment of the moved document sees, but the schema judge reads a document's path, its
frontmatter and its body's tags, a body link's rewrite never changes a tag (the text layer
proves each rewrite by reading it back), and a frontmatter Markdown link is no link; so a
cascade changes a judgment only where it respells a frontmatter wikilink in a field a rule
reads by value — a `match.frontmatter` key of any rule, the tags field, a field declared a type
other than text or link, or a field whose combined constraint holds a closed set, a length
limit or a forbiddance, or on which a finding stands, at any state its holder may end in: its
before-state, its fixes composed where it stands, and its route and fixes composed where that
route lands. A frontmatter wikilink may be respelled where it resolves before the plan to
exactly a routed document and is not a bare single-segment stem, which keeps naming the
document since a route keeps its file name, unless a route of the batch carries a document of
that stem across the ambiguity-ignore set, as the store's own rule reads it; and where the text
layer can place it, since a link with no bytes a rewrite can write over is left as written by
every cascade. A placed link for which no spelling of the destination reads back still counts
as one that may be respelled, which keeps the check local. A route whose cascade may so respell
a link is skipped as `respells_a_judged_link`, naming the holder and the field; no other
route's cascade is judged in planning. The batch's routes are read together, through one
batched read of the resolution door over an overlay of every route and the routed documents'
own frontmatter links probed beside the links the store holds, and each holder of such a link
read and judged once, so the check costs the links under the routed documents' keys and is the
same whatever order the routes are made in. That cost, and the plan's one resolution's, rests
on the resolution door reading what each key could name once per judgment, however many links
hold the key and however they interleave with other keys' links, and on each chunk of links
paying upkeep for its own keys only, never for the keys the overlay names (below). So routes
cost what their links touch: where their documents share one class — a stem, a dotted stem,
links written with the extension — not the class once per link, and where each names a class of
its own, not every route's keys once per chunk. Destinations are then claimed in batch order: a
destination something stands at — a document a route of the batch moves away included — or
beneath a document that stands, or at, above or beneath an earlier route's destination, is
`destination_taken`; a destination whose reach descends a folder the host cannot list is
`unlistable_folder`, its note naming the folder, since what stands there is unknown, and the
rest of the repair proceeds; a skipped route claims none. **The resolved plan is held to its planning's
claims.** What the planning claims of every selected finding its document's judgment names —
fixed, dropped, or still standing where the document ends — is compared with the applier's
judgment of the resolved plan, cascades and all; a plan that introduces a violation, still
holds a finding an operation cites or the planning dropped, or no longer holds one it left
standing on a document it writes, is refused as `vault/plan-refused` with a note naming the
repair defect. A judgment another check stops first — drift since planning, a failed condition,
a vault that does not read — answers as the applier answers it, and so does a plan the schema
passed that the write kernel's judgment of its targets then stops, or whose forecast does not
read: the judgment is held to the claims only beside the preview it completes. A document's
field fixes compose in finding order (link fixes last) — kind, field, offending value — onto
the bytes the earlier ones left, each judged there by the applier's own schema check, the one
judge, against the document's before-state, judged once, and against the state it composes
onto, whose judgment is the previous fix's own. Tag fixes follow as one name batch, and anchor
fixes compose last over the settled routes as another; refused sets are halved as above. A fix
the applier would refuse, or one bringing back a violation an earlier fix took away, is skipped
and the next composes without it, and a fix after which the document still holds its finding is
no fix. Every selected finding the judgment of a document's bytes concludes — a rule's, an
undeclared tag, one about the document whole — is decided against the composed document at the
end: one it no longer holds is dropped, neither fixed nor skipped, so a fix taking a document
out of a rule's area drops that rule's selected findings and a removal taking a tag with it
drops the tag's. A link finding is no conclusion of that judgment. A missing-anchor finding the
closest-heading suggestion fixes is cited instead of skipped; planning skips the other link
findings it does not follow from their rows, and the resolved plan settles only those left
skipped after the whole resolution: the batch hands back, with each skipped link finding, the
family, address and frontmatter field of the link at the finding's ordinal in its holder (read
beside the finding by two index seeks, no statement of its own), and the finding is dropped
where the plan's resolution change set — keyed at the after-state, the holder as the batch's
routes leave it and the address as an authored rewrite or cascade respells it — shows that link
no longer holds it: a broken link that now resolves, an ambiguous link that now names one
document or none, a missing-anchor link that now names none or several. A link with no entry in
that set keeps its finding unless a declared forbidden removal deletes its field. Derivation
records the top-level frontmatter field on each frontmatter link. Planning records each
admitted declared `field/forbidden` removal whose operations enter the plan, keyed by the
finding row's holder path and field before any route. Settling drops a link finding whose
stored field that removal deletes from its holder, even though the resolution change set has no
entry for the removed link. A rename keeps the link in its new field and records no removal. A
body link has no field and is judged by the resolution change set alone. A missing-anchor link
that now names another single document stands, as a declared limit: judging it would need the
store's anchor predicate asked of the new document. A holder whose cascade respells some links
of an address and leaves others as written is a declared limit too: the plan names a link by
holder, syntax and address and never by ordinal, so where the forecast advises on a link of the
old address the finding is read both ways, respelled and as written, and dropped only where
neither holds it; one may stay listed though it no longer holds, and none is dropped that
holds. Each fix is judged where its document ends, so a plan is resolved once and judged once
more, whole, as the backstop above. A fix is skipped with its decision data, and every skip of
a finding that judged a value carries that value: `no_declared_fix` where no rule declares a
fix, `conflicting_defaults` where defaults disagree and `tie` where synonyms, forbidden fixes
or routes do, each with every candidate and its rule (members of a closed set that fold
together tie with no rule), `ambiguous_capture` where a default or a route reads a capture its
rule's `match.path` binds several ways, `destination_taken` and `respells_a_judged_link` for a
route as above, `rename_onto_occupied_field` where a rename's field is already held,
`brings_in_required_fields` naming each field and its declared default where the fix brings in
a rule requiring a field the document lacks (a field whose rules declare differing defaults is
named with none, and the skip's note says so), and `judge_would_refuse` with its candidates
where it introduces any other violation, or where a route fills to no folder a document can be
moved into, `below_threshold` and `excluded_class` as above. A finding the rules conflict over
is `rules_conflict`. Move-following emits five link-fix skip reasons. The similarity suggestion
emits `too_common` and `too_short`. They skip a similarity suggestion for a broken link and
carry the query stem as the entry's value: `too_common` where the rarest trigrams the query
needs exceed the postings cap (the note names the trigram past the cap) and `too_short` where
the stem is below the shortest admitted query, three characters (the note gives it).
`no_recorded_hash`, `no_holder`, `several_holders` and `several_tombstones` skip a
move-following fix: the one tombstone found recorded no content hash, no live document holds
the hash, at least two live documents hold it, or at least two tombstones match. The first two
name the tombstone's path in their note; the last two read to two and stop, so the note names
the two paths and says "at least two" and the entry carries no candidate head.
`link_not_rewritable` skips a link fix with one answer that cannot be written to it, because no
spelling reads back to the destination uniquely from the holder or the text layer refuses the
edit, its note carrying the reason. The similarity suggestion also emits `link_not_rewritable`,
and so does the closest-heading suggestion when its text edit cannot read back. A suggestion's
score is note text, never a field. Any other finding the plan makes no fix for is skipped with
its reason: a document that does not read — a path derived state cannot hold (not UTF-8, or
spelling no document path), a body that does not decode, an unreadable document, or a
frontmatter block nothing read — is `unreadable`, as is every finding a fix would answer of a document the planning view finds
no bytes for; an ambiguous link is `ambiguous_link`, with the candidate head its finding is
filed with, which is the class at the snapshot the repair reads because link health is
re-decided in every changeset; and a finding no rule declares a fix for is `no_declared_fix`,
with the value it judged where it has one. **Judging on bytes is a declared cost of repair
planning.** One view of the vault, remembering each name it reads, serves the fixes and the
resolution: each document holding a finding a fix may answer is read whole once, beside
resolution and never a second time, and so is each document holding a link a route's cascade
may respell, since the cascade composes its rewrite from those bytes, which also tell whether
its frontmatter holds that link, judged only where it does; a document holding no such finding
or link is not read. Those bytes stay held for the batch's planning, so the planning heap grows
with the bytes of the batch's fixed documents and of those holders. The plan carries a
provenance block recording what it was planned from: the write generation of the snapshot it
read, the findings each operation fixes, the findings it skipped in batch order, and `cursor`,
the position after the last document the batch covered, present exactly when more findings
remain. A first batch, one request carrying no `after`, also carries `remaining`, the exact
number of selected findings left after it. The store's batch read takes that count in the same
call, as one more statement a validate's summary reads — the selection's tally less the
findings the batch holds — so it is counted into the batch's work and explained with its plans,
costs the findings the selection admits, and describes the batch's own snapshot; a continuation
carries none and runs no such statement. The block has a slot for repair advisories, which a
repair notices about the vault's fields and schema and no single finding states, in one of
three states: absent, `omitted` with the reason `narrowed`, and `computed` with its `items` and
`total`, truncated exactly when it holds fewer items than its total. A repair advisory is a
record that names fields, rules and a bounded sample of documents (at most five, with their
exact total) and carries no operation; its kinds are `mixed_types`, `mixed_shapes`,
`undeclared_uniform` and `near_duplicate_fields`, the last two with a `yaml` fragment, and
`schema_hygiene` for a rule that matches nothing, a closed-set value no document holds, or two
rules whose combination admits no document. `Host::repair` computes the catalogue on the first
batch without a path or document predicate, in preview and apply. A narrowed first batch
carries `omitted: narrowed`; a continuation carries no slot. Kind, severity and rule narrow
findings and do not narrow this pass. Advisories stand in catalogue order, then by key or rule
name bytewise, with hygiene ordered as rules matching nothing, unused closed-set values and
empty combinations. The longest prefix fitting 64 items and 32 KiB of serialized JSON items is
kept, YAML included, with `total` exact and samples bounded to five paths. YAML declares
uniform fields by `fields` type and shape, and renames each alternate spelling it may move
through its own selectorless `forbidden`/`rename_to` rule. An undeclared uniform key is
reported only where its declaration loads beside the current schema. The schema-only judgment
runs once per key named by a selector, `required` or `one_of` statement: selector values,
closed-set members or synonym targets that do not read as the observed type, required defaults
that do not read as that type or shape, or two selector values whose distinct readings become
equal leave it unreported. A spelling the config names for use is never renamed away or
forbidden by that YAML: a declared field, a key a rule's selector, `required`, `one_of` or
`max_length` reads, a `rename_to` target, a `frontmatter_defaults` key of a `creatable` rule,
and the tag carrier `tags`. A spelling a rule forbids is never the target and does not count as
named when the target is chosen. The target is the one named spelling when exactly one is
named, and otherwise the most-used spelling neither named nor forbidden, ties bytewise
smallest. A spelling forbidden with a declared fix (`remove` or `rename_to`) is left to that
fix, because a second, different fix on it ties and repair skips both; one forbidden with no
fix and not named renames like an unnamed spelling. Where no YAML that loads can clear a group,
the YAML renames what it may and the advisory stays, naming the group: a document holding two
spellings keeps both, since repair skips each rename onto it with `rename_onto_occupied_field`,
naming the document, for the caller to merge; a document whose value the target's declaration
refuses keeps its spelling, since repair skips that rename with `judge_would_refuse`, naming
the document; two or more named spellings stay apart; a named spelling that a rule also forbids
stays apart from the target, since it is never renamed away and never the target; a group whose
every remaining spelling is forbidden has no target; and a spelling left to a forbidden fix
stays in the documents its rule's selector does not match.

**The pass has a declared cost on the host's `repair_advisories` read account.**
With R rules, N documents, selector complexity S, K distinct keys and V value rows,
field reads cost K distinct-key seeks and per-key tallies over at most N K presence
rows and V value rows. Each rule and declared closed-set member runs a LIMIT 1 find;
a member whose declared reading finds no use also seeks unreadable synonyms by
exact written text, keeping the declared container. Each find costs its driving seek
and the documents its other parts reach and reject. S
includes selector values, glob characters and member/synonym checks; memberships
and filters can revisit value rows, so the read limit is
K + V + N K + R + S (V + N + 1), plus P log₂(3G) for each reported
near-duplicate group of G spellings whose merge reads P presence rows. Rule pairs
cost R² over the schema with no document read. Memory grows with K: one spelling
entry per distinct key, at most 64 items / 32 KiB in each kind's collector, and no
document payload. The counter lane varies each parameter separately and pins the measured work;
narrowed repairs still pay selection only.

A cursor that is no repair's is refused as a
validate refuses a foreign cursor: `request/cursor-not-taken`. A selection holding parts
the builder cannot apply as asked, such as a predicate on a key the vault does not hold, is
refused in both modes as `request/unsatisfied`, naming every part as a read reports it
in-band, before anything is planned: a read answers such a part and matches nothing, and a
write goes no further than that nothing. The cursor names a document
path and no finding, so it survives the findings behind it being derived again, and the
continuation reads only the documents after that path. Provenance is a record, never
checked when the plan is applied: a plan applies the same whatever its block says, and the
fresh plan a refusal answers carries none, since it is planned from the operations the
vault still owes, not from findings. A caller refused a repair plan runs the repair again
with the `after` it sent. The batch's `moved` reading is not carried: a repair cursor names
a path and the batch reads the state that stands now, so nothing in it is the caller's to
act on, and the apply seam carries no such field. The batch read's in-band advisories are
dropped as a `where` target's expansion drops the find's.
`Host::vault_migrate` brings a registered vault's control files up to the versions this build
reads, through the same seam. It reads the schema where the registration reads it — the default
`.norn/schema.yaml` or the `schema_source`, inside the vault or out, where its rewrite lands
too (ADR 0034) — and the config, each as it stands on disk, and walks each up its ladder
(`norn-config`): a version reader and one step per version, each step a text transform that
edits only what its version change touches, so no normalizer re-renders the file. A rewrite
whose output does not hold every comment of its input is refused, naming the comment, rather
than the comment lost. A file at the version this build reads plans nothing, a file that is not
there is never created, and where no file is behind the vault is `already_current`. Each file
behind is one `write_control_file` of its rewritten text, the rewrites of both files are one
plan. The plan pins the registration that supplied the control files, even for a name
selection, so a changed schema source cannot redirect a confirmed migration. A direct apply
sends the host's own resolved plan. An optional `expected` carries a complete resolved plan
as a precondition in either mode. The host derives the native migration only to verify
the complete plan for equality. A change in target membership or source bytes refuses as
`vault/migration-refused`, including when no rewrite remains. A stale registration
returns `host/registration-changed`. A different root identity on an otherwise current
migration plan returns `vault/root-changed`. Other plan mismatches, such as an edited
operation, return `request/plan-invalid`. A preview still writes nothing. A confirmed apply submits the
verified expected plan itself. Either apply reloads the same registration under what landed,
as `init` does, answering a refused reload beside the landing. A
file whose version cannot be read, one ahead of this build or with no step from its version, a
rewrite that loses a comment, and a file another writer changed between the migration's read
and its plan — or between its plan and its apply, whose drift refusal is not passed on with its
fresh plan, since that plan's whole-file content was composed from the bytes that drifted — are
refused `vault/migration-refused`, naming the file. Both shipped ladders are empty: the schema
has had one grammar version and the config one shape, so today every vault that attaches is
`already_current`, and a suite reaches a real rewrite only over ladders of its own, behind
`induced-failure`. The ladders are a dormant carrier whose consuming layer is the first
versioned change to either grammar; a change made in place at the version a file already
states, such as the schema rules at schema version 1, consumes neither, and a schema in the
earlier shape refuses at read as an unknown key does. The first step also owes a reader of the
older version, since a vault attaches only under a schema the build can read and the migration
plans over an attached vault. `apply` is the same flow entered with an externally supplied
plan, either operations or a resolved plan from a preview. Repair is a planner over the
findings table feeding the identical applier; its plans cite the finding generation they were
planned against, the findings each operation fixes and the findings it skipped, in a provenance
block that is a record and never checked at apply, and repair reads the live ambiguity class
rather than a finding's snapshot. A request states whether it previews or applies; the wire has
no default mode.

A plan is a self-contained value naming its vault by address and carrying the vault's root
identity: the host holds no plan between requests. A resolved plan carries its operations,
each target's before- and after-state — absent, or the hash of the bytes present and
whether those bytes decode as a document, by the derivation's own rule — and the conditions
its planning read, never the bytes of a file it did not author. Which documents a plan
carries byte for byte is one rule, read from its operations and their lineage by planning
and the applier alike: a file some move names, which no other operation or expected value
names, on whose before-state no edit, link rewrite or cascade composes, and which no
case-only rename lands at another file's spelling. Planning and the applier read a carried
document streamed, keeping its hash and whether its bytes decode, whatever refills its name;
the applier reads such a name whole only where it finds it already holding bytes composition
wrote there, as a re-sent plan does. The write kernel
stages every target holding it — a create, or a replace where a chain of moves refills a
name — as a streamed copy of its source, held to the hash the plan carries. The links a
carried document holds are the store index's, taken where the index derived them from those
very bytes, and so is the frontmatter the applier judges it by again at its destination
where a schema rule reads where a document stands: the store's canonical projection
(`documents.frontmatter`), taken where the index derived it from those very bytes, never the
field pillar's rows. **A carried move holds no copy of its document once the vault has
indexed it, only its frontmatter's projection while it is judged; where the index does not
vouch for it, planning and the applier each read the file whole at the plan's hash, one
copy, and take its links, and the applier its frontmatter, from its bytes** — a declared
limit, kept
because a plan and its re-send must finish over a vault whose index lags its files (ADR
0037), as a move did before it carried anything. A move an edit, a link rewrite or its own
cascade lands on is not carried: it reads the moved document whole, once, and composes from
that one held copy, and the rewrite it composes is new bytes the plan authors. Verifying a
rewrite re-scans those bytes whole beside the held copy — the held copy, the rewritten bytes
and the parser's tree over them live at once — which the memory lane's 4 MiB fixture of plain
prose lines measures at about five times its document and bars as a regression floor; the
parser's tree grows with how densely a document packs Markdown nodes, so a document of short
lines or lists peaks higher. Where its own cascade lands, planning has already streamed it
once, so it opens the file twice. Every template value
resolves at planning, so the applier recomposes each target as a pure function of the
before-states and the operations: before staging anything it runs the plan's operations
again, through the planner's own ordering and composition, over the vault with every target
at its recorded before-state and in the plan's recorded order, and refuses unless that
order is the one the operations' dependencies give and the result is exactly the plan's
transitions — one per file, none missing, added, repeated or changed, every operation
acting and every author condition the operations carry checked. A plan that fails this is
not what its operations do, so its own shape is wrong: it answers `request/plan-invalid`
with a `transitions_disagree` fault naming every file it disagrees at, and no fresh plan,
since no target drifted and the caller's fix is to preview its operations again. Whether
bytes decode is a fact of the bytes, so a plan recording one hash's bytes as decoding at
one state and not at another, or otherwise than bytes the applier holds with that hash
decode — bytes a target holds before, bytes it holds landed, or bytes composed again —
answers the same; bytes no held bytes share a hash with, the before-state of a target
already holding its change, are gone, and the record stands for them. Whether the
transitions name exactly the files the operations touch, each once by the vault's own
identity rule, is judged before the vault is read, so a transition no operation accounts
for is never reported as drift, whatever before-state it guesses; a changed before-state on
a file an operation touches is drift, as a foreign edit is. A source is not replaced or
removed until every other target drawing content from it has durably landed, and a plan
whose content dependencies form a cycle is refused at planning; the applier refuses one as
`request/plan-invalid` too, by the planner's one content-cycle rule over the plan's
recorded order, a cycle closed through a name the plan makes and removes again among them.
Each condition is recorded and checked as the vault would stand with every target of the
plan at its after-state, after taking in the facts the watcher has delivered, so a plan's
own progress never changes one.
Applies run as a job holding the entry's claim, one at a time per registration; the request
waits for the outcome through `PendingApply::wait`, after admission, and a caller that stops
waiting does not abort the apply. Mutation
preconditions are checked against the states and conditions the plan carries, not against
the snapshot a planner read through
([ADR 0037](decisions/0037-a-plan-refuses-exactly-the-violations-it-introduces.md)).

Beside the four kinds that place, edit, move and remove whole documents, a plan carries
`create_by_rule`, which names a schema's creation rule (the vault's inbox where it names
none) with the variables, frontmatter fields and body it takes. Planning expands it, before
ordering and at its place in the plan, as a folder move expands, into one `create_document`
keeping its identifier, requirements and conditions, so a resolved plan carries only the
concrete create and every template value is fixed at planning: a resolved plan sent again
writes the path and bytes it was previewed with, however the clock has moved. **Re-planning
never renumbers**: a refused resolved plan's fresh plan carries the concrete create, never the
rule, so it cannot allocate again — a caller that wants a new number re-sends its operations —
and a re-sent resolved plan writes the previewed path even where that number was freed after
the preview, the resolved plan taking precedence over what allocating now would give. Two
writers landing identical bytes at one name land one document, the second reported found, not
wrote. The rules are
the pinned schema's, the declaration the plan ground carries and the applier's schema check
judges the result under. The host's clock is read once per plan, the first time a creation
needs it — any creation by rule, whose target and templates may read it, and a rule default
reading `{{now}}`, `{{date}}` or `{{time}}` that is proposed for a field or compared with a
filled value, even where the field then conflicts — and every template and default of the plan
fills from that reading; a creation needing no reading never fails on an unreadable clock.
A repair plan's rule defaults, its routes and the planning its operations resolve through
share one reading, taken the first time a default or a route it fills reads a clock token;
a clock that gives no reading leaves each such default's or route's operation unresolved,
and the repair is refused as a creation is. Every reading goes
through one counted seam, tallied as `clock_reads` on the account the planning thread works
for: the read account for a preview's or a repair's planning hold, the job account for an
apply's planning.
The text is the rule's
frontmatter defaults, each string scalar filled and every type and order kept, with the
caller's typed fields laid over them — an overriding field keeping the default's place, a new
one following in the caller's order, none filled as a template — then the caller's body, else
the rule's body template filled, else nothing; the inbox has no frontmatter defaults and no
body template. **Then the rule defaults** ([ADR
0035](decisions/0035-a-schema-rule-selects-documents-by-their-frontmatter.md)): the schema
rules matching the document so far fill each required field no earlier layer wrote,
re-matched to a fixpoint, so a default that brings a rule into scope brings its defaults too; once settled,
each filled field is judged again against every rule matching the final frontmatter and path.
Any disagreement, in a round or at that re-check, leaves the creation unresolved naming each
conflicting field and every candidate value with the rules proposing it, and a default read
from a path capture its rule binds several ways leaves it unresolved naming two bindings. The
caller's values and the creation rule's are never judged again or overwritten, and a key
either sends is theirs, null included: **omit a key to take its default; send null to ask for
no value**, which the write gate judges, a required field held null refusing as missing, and
no caller line is rewritten. A capture takes
the same chain beneath the caller's fields, and so does a document created at a path: its own
frontmatter is the caller's values, each filled field is set into it by the one composition a
`set` writes a field by — at the end of its block, or in a new block where it carries none, a
composition that would drop a comment refused — and every byte it sent otherwise stays; one
whose frontmatter does not read fills nothing, and the write gate judges what was sent. A
required field nothing defaults stays missing, for the write gate to refuse.
It is written through `norn-text`'s one renderer, the frontmatter block with LF line endings
and the body exactly as sent — its own breaks, CRLF included, and an unterminated last line
kept. A document with no field is its body alone, unless the reader would take the body's
first line as opening a frontmatter block (`norn-text`'s own fence rule): that body is set
under an empty block, so it reads back as no field and the body as sent. `{{seq}}` is one past
the highest number already used in its slot —
the folder and the file-name text around the number, every other token filled — read from the
names that folder lists, the same files vacancy reads and never the index, and from every name
the plan itself puts a document at, so two creations on one slot in one plan take consecutive
numbers and a name the plan removes still holds its number; names are compared under the
root's case rule, a directory at a matching name counts because it occupies the name, and a
gap is never filled. Each slot's folder is listed once for a plan and folded into a running
highest number as the listing streams, never collected (invariant 1). Two limits stand: on a
root that folds case, a rule whose target folder is spelled in another case than the vault
lists never creates, left unresolved naming the listed spelling; and a name in another Unicode
normalization than the target's is not counted, so a number it holds may be allocated again.
Allocation is a reading, not a reservation: a
name another writer took before the plan lands is drift or a taken name, refused as any
create's is, and the caller plans again. An unknown rule, a capture where no inbox is
declared, a declared variable missing or an undeclared one supplied, a value that would break
the target's path, a number past what the allocator counts, a slot folder the host cannot list
or descend (named, since the numbers it holds are unknown, while the plan's other operations
still resolve), a clock outside the years
`{{date}}` writes, and a document the renderer refuses leave the operation unresolved naming
why; rule defaults that disagree and a default read from a capture bound several ways are
named structurally (`defaults_conflict`, `ambiguous_capture`). A resolved plan still carrying
one is `request/plan-invalid` (`unexpanded_rule`).
A plan also writes the vault's control files, through one whole-file kind,
`write_control_file`, which names its file by role — the schema or the config — and carries
its whole content. The planner maps the role to the in-vault path a transition names it at,
`.norn/schema.yaml` or `.norn/config.toml` (`norn-config`'s convention), and reads that
target as a control file rather than as a document, since the vault's walk does not enter
the schema's path: it is created where it is absent and replaced where it stands, guarded by
the state it held like any target, so create exclusivity and drift refuse it as they refuse a
document's write. The schema's role is resolved against the registration
([ADR 0034](decisions/0034-a-schema-write-lands-where-the-registration-reads-the-schema.md)):
the transition keeps naming `.norn/schema.yaml`, and the planner and the applier read, stage
and publish it at the file the registration reads — that default, a `schema_source` inside the
vault, or one outside it. A write outside the vault root is anchored at the source's folder,
whose identity staging records and publication checks again, and stages in the vault's own
shadow home; where that home cannot rename into the folder — it is on another filesystem, or
it is the in-vault fallback, which the kernel reaches only through the vault root — the write
does not resolve, naming why. Such a landing records no own write, since the ledger names
vault paths only. A plan therefore does not say where its schema bytes land: a re-sent plan
lands where the registration reads the schema then, guarded by the before-state hash. Content its role's parser does not
read leaves the operation unresolved at planning, and a resolved plan carrying such content is
`request/plan-invalid`, so a plan never lands a control file the next reload would refuse.
A control file is no document: it is not judged under the schema, it is no link's candidate and holds no link the vault reads,
and the changeset records no row for it. No document operation resolves at a control file's
path or at a name beneath it, so none writes a control file or makes its path a folder. A
plan writing a control file beside a document
operation is `request/plan-invalid` (`control_file_beside_documents`), which is ADR 0037's
"a plan that changes a vault control file changes nothing else". Landing one takes nothing
into service: the watcher's control-file facts are discarded, so the vault keeps serving the
declaration it pinned and reports the authored file as a reload pending until a reload or a
recovery reads it.
A `rewrite_anchor` respells every heading anchor written `from` on links of its syntax at
exactly its written address in one document where the plan leaves it, preserving the
address, title and embed marker; block references never match, and matching none leaves
it unresolved. It authors no address, so move cascades still respell that address.
A `rewrite_tag` respells every body token and frontmatter tags entry whose
whole name equals `from` under the tag fold to exactly `to`, preserving each marker's
spelling convention; matching none leaves it unresolved, and both kinds prove their edits
by reading the document back. A frontmatter tags entry with no literal place of its own is
respelled by rewriting the tags field whole in its own flow or block spelling, as a
`set_frontmatter` of a flat list over a flat list is, wherever the rewritten field reads
back, as it does for a flow-list item (`tags: [a, b]`) or an escaped scalar that ends the
field. A folded scalar, and an escaped block-list item followed by another entry, refuse
and write nothing. Block-list items with a literal place and body tags are edited in
place. All acted name operations of one holder compose in one batch per kind, after its document-local operations and before address cascades. A shared
proof refusal is searched by halving over the same starting bytes, with each operation's
own position and detail kept. Survivors compose again as one batch over those bytes; a
refused set with no individual refusal is refused whole.
A plan also carries document-local kinds: a frontmatter field set, removed, pushed to or popped from, the body
replaced, and a section replaced, deleted, appended to, or written before or after its
heading. Each composes as a pure function of its one document's bytes through `norn-text`,
which proves every splice by reading it back, and addresses a section through the one
shared heading resolver a read and a wikilink anchor use. A frontmatter value may be any
shape the value model holds: a map, a list of maps or a list of lists is written in block
style, two spaces deeper per level, an empty collection as `[]` or `{}`, and a set that
changes the shape a field holds, or writes or replaces a nested value, rewrites the field's
whole entry; a set of the value a field already holds changes no byte. A push or a pop on a
block list splices or deletes only the lines of the items it adds or removes, an item
spanning several lines included, and every byte it does not change stays; a flow list, or a
block list whose items do not each re-read alone as themselves, is rewritten whole. A set of
a flat list over a flat list rewrites the list where it stands in its own flow or block
spelling, and a YAML comment inside that entry is not kept, nor is one inside a tags entry
`rewrite_tag` rewrites whole: a declared limit of frontmatter comment support, where
comments are rare. An edit
that cannot be made leaves its operation unresolved: a push onto a scalar or a map, a pop
or a removal of what the document does not hold, a heading that is ambiguous, missing or
inside a container, empty content to append or insert, and a refusal `norn-text` makes —
among them a whole-entry rewrite that would drop a comment. An edit that rewrites what the
document already holds — a field set to its value, a body or a section replaced by itself —
resolves to a transition whose after-state is its before-state, and lands found.
A resolved plan carries only path targets. Planning expands a
frontmatter operation's `where` target first, into one operation per document it matches,
each naming its document by path and keeping the original's kind and conditions, in path
order at the original's place. The match is the find builder's, run in process on the one
snapshot the request plans against — a preview's read-hold snapshot, and for an apply a
snapshot on a read handle the store mints for the job through the coverage's read seam the
first time a `where` target or the plan's resolution change set asks, held inside the
entry's claim for the job's planning and the applier's check, held through staging and
publication, and given back just before the apply's changeset commits — so a `where` matches what a `find` at that instant would answer. A mint
that fails there answers reader-unavailable, as a read's does, and changes no trust label;
what the mint ran is counted in the host's account of its jobs. The match set is not a condition: each expanded operation is guarded by the
before-state of the bytes it composed from, as any write is, and a resolved plan sent again
writes exactly the documents it was previewed with. A `where` that expands to nothing does
not resolve, in words: an empty predicate list, which is never matched; one matching no
document, naming its predicates; and one the builder cannot apply as asked — a part it
reports unsatisfied, such as an unknown key, or a request it refuses — naming the report. A
matched document the files no longer hold leaves its own expanded operation unresolved, as
any path naming no document does. A matched document whose file no longer hashes to the
content hash the store indexed it under — a change the watcher has not yet delivered, which
may be the edit that makes it stop matching — leaves its own expanded operation unresolved
too, saying the plan should be re-sent once the vault has indexed the change: its
before-state already carries that edit, so the write guard alone would let a stale match
overwrite it. The indexed hash rides the find builder's page rows, never the wire, and a
preview and an apply judge it alike. A document the store does not list yet is not matched,
as a `find` at that instant would not list it. An authored `where` operation carrying an identifier or
a requirement is `request/plan-invalid` (`expanded_target_ordered`): it expands to several
operations, from the vault as it stands before the plan.
An author's condition — a content hash, or an expected frontmatter value that is absent or
reads as exactly one value — is checked at planning, against the document as it stood
before the plan: on a file the plan writes it becomes that target's before-state, and on
any other file it travels as a condition on the file's content, which the applier checks
as any condition. An expected value on another file is therefore a whole-file content-hash
condition: any change to that file refuses the apply, one that leaves the field as
observed included, and the refusal's fresh plan judges the field again. A schema violation
that stood before the plan, its identity unchanged, does not refuse, even on a field a
frontmatter kind writes or for a tag the plan writes a different number of times (ADR
0037): a repair rewriting `[complete, bogus]` to `[done, bogus]` writes `status`, and
`bogus` keeps its identity. A plan's `force` lets through the schema violations its results introduce and lists each, in
the shape a refusal carries, on the preview's forecast, the applied report, and an
interruption for the targets that landed; it bypasses no other check, and a refusal's
fresh plan carries it, with a forecast listing what a preview of that fresh plan would.

Link cascades follow what a plan moves. A document move, a document removal and a wikilink
rewrite change what links elsewhere in the vault resolve to. In a resolved plan each carries
its cascade, one `rewrite_link` per document, syntax and address among the links it changes,
which an author may also write as an operation of its own; the plan records every link whose
resolution it changes as a condition naming the link as the plan leaves it — by its holder,
its syntax and its address as written, protocol prefix included — with what it resolves to
before and after the plan, a link the plan removes or respells away being no entry, since
that file's hashes guard it; and the forecast names the links the plan leaves as written,
leaves broken, makes ambiguous or retargets — a link retargeted being one the plan resolves
otherwise without rewriting it, an ambiguous one or one leaving a document for another, as a
document appearing at or leaving a suffix link's exact path makes it — and the files a
folder move leaves behind. Each side of a link is judged as a read judges it, directory marks
included: a path target left without a document beneath a directory marked unreadable is not
judged, so it is never forecast left broken, and the marks are probed only for the links the
plan judges that resolve to nothing. A moved holder's own relative link no spelling uniquely reaches
is left as written and advised where the move changes what it names. A folder move expands
at planning into one document move per document the folder holds, at any depth and in path
order, as a `where` target does, each keeping what the folder move carries beyond its kind;
every other file beneath the folder, and every place there the vault's walk does not enter,
is left behind and named. A folder moved onto itself, to another spelling of itself, beneath
itself, or naming no folder or one holding no document is left unresolved in words, and an
authored folder move carrying an identifier or a requirement is `request/plan-invalid`
(`expanded_target_ordered`), as a `where` operation carrying one is. A delete says what
becomes of the links naming its document: rewritten to `rewrite_to`, left broken where
`allow_broken_links` says so, or — saying neither — forbidden, so that a delete any link
names does not resolve. The `move`, `delete` and `rewrite_wikilink` requests compile to one
such operation each. A cascade on an authored operation or on a kind that does not cascade,
a folder move left in a resolved plan and a `create_by_rule` left in one (`unexpanded_rule`)
are `request/plan-invalid`.

**A document move plans its cascade.** Planning composes the plan without any cascade first,
and once every operation acts asks the store's resolution door, through the overlay and
probes the change set itself reads, which links resolve before the plan to exactly a
document a move carries away and after it not to exactly the file the move lands it at — the
one rule the change set records and advises by too. What is compared is the document, not
the path: a path the plan vacates and refills — a move's source another move or a create
fills again — is overlaid as holding another document, so a link naming the one that left is
found there and follows it, though its path still resolves. Each keeps its family, form and
optional `.md` extension. A suffix link takes the shortest suffix naming the target alone
with at least its written segment count, or the whole path where shorter. A `./` or `../`
link of either family writes the exact path from its holder's folder; `/` and existing
`vault://` links write the exact path from the root. Wikilinks keep literal characters.
Markdown destinations keep their escaping style: an unescaped style protects `%`, `#`, `?`,
`<` and `>`, and the text layer also encodes whitespace, controls, parentheses outside angle
brackets. Backslash escapes, entities and `|` are encoded in either form, leaving other
characters raw. Spaces inside angle brackets remain literal. Each candidate is probed
through the same door from the holder where it stands after the plan, and the first that
reads back as that file written. A moved document's own relative links are read from where
it stood and, where a spelling no longer reaches the same file from where the document
lands, respelled toward it, or where the plan carries it, attachments included. A link
ambiguous before the plan is never rewritten, and a move keeping its document's stem, or a
relative link between two documents one folder move carries together, needs no rewrite. Each
rewrite rides the move landing the document it names — a moved document's own relative links
ride that document's own move — at its holder's after-state path, and composes after every
operation on the holder's final bytes through `norn-text`'s link rewriter — the bytes
planning read it from — every rewrite naming one holder in one batch over one parse, so no
rewrite respells a link another wrote, whichever move carries which. A batch costs time
linear in the holder and its rewrites, up to a logarithmic factor, and is proven by one read
of the rewritten holder back; one that does not read back whole is searched for the rewrites
to leave as written, its reads following the rewrites refused, and past a bounded number of
reads of the holder (`norn_text::REWRITE_PROOF_READS`) nothing is written there and every
operation writing into it does not resolve, its detail saying to send fewer at once. A
cascade's holder is a file its move touches: the two stand or fall together, and a holder an
operation that does not resolve touches takes the move down with it, while a move that falls
takes down only what shares a file its own kind names, since its cascade falls with it. The
forecast says of a link a move's cascade did not follow why it stayed — the text layer's
reason, `skipped_target_has_twin` where the target's full path has a comparison-key twin,
unrepresentable where no spelling read back, or ambiguous — in place of what its resolution
alone would say; the link keeps its entry. It says so even where the cascade respelled
another link of the same holder and syntax to the same address, so the two share one key:
which links of a key a holder's batch left as written is read off the batch itself, by
planning and by the applier's recomposition alike for every holder not yet landed, since
every link under a key a rewrite writes reads as written. For a holder an interrupted apply
already landed, its bytes cannot tell a kept link from a written one, so a re-sent plan's
forecast can omit or mislabel that holder's skip advisory, while the condition entries the
applier checks stay exact. The applier recomposes a plan's cascades and never generates one:
a backlink another writer adds after planning is an entry the set computed again holds and
the plan does not record, which refuses the plan, and the refusal's fresh plan generates the
cascade afresh from the links standing then. The applier does not hold a resolved plan's
cascade to the one planning would generate: a hand-built plan whose move, rewriting delete
or wikilink rewrite carries a cascade omitting a rewrite records the link that rewrite would
have followed as the set computed again records it, and lands leaving it as written
(NORN-297, an open question).

**A document delete reads its backlinks the same way.** A link is a backlink of the document
a delete removes where it resolves before the plan to exactly that document — wherever the
plan's moves carried it first — so a link naming several documents is a backlink of none,
and a link the document holds goes with it. Backlinks are read from the same door, overlay
and probes, at the plan's after-state: a link in a holder the plan removes or edits away is
none, and one the plan adds is. A link a link rewrite respells is judged by the text it had —
the address the rewrite matched, read from where its holder's content stood before the plan —
never by what its new spelling named before the plan: a link a move's cascade respells to
the name of a document a delete removes is no backlink of it, and a backlink a cascade
respells, away from the document or from where its moved holder lands, is still one, so the
applier refuses a plan sent back forbidding the links naming that document. The one
exception is a backlink an authored link rewrite or a wikilink rewrite decides, whose author
said what it names: once respelled it is none, and where its rewrite leaves it as written it is
still one. A delete saying
neither flag that a backlink names is left
unresolved, its reason naming every holding document once, in path order, and how many
backlinks there are, so its plan answers `vault/plan-refused`. A delete leaving them broken
lands, and the forecast advises on each link it leaves broken. A delete rewriting them reads
its `rewrite_to` through the same door, as a wikilink written with it is held, where the plan
leaves the vault: naming no document there — the one the delete removes among them — it is
left unresolved in words, and
naming several, with the head of them a store built at the after-state would report and the
ambiguous end named `target`, the only read of the door past the bound a link's judgment reads.
Naming one, every backlink not already naming that document after the plan is respelled to
it in both syntaxes, each in its own form by the spellings a move's cascade writes, its embed
marker, title and anchor kept — an anchor the new document holds no heading for is a link
health finding after the delete, not a refusal — and rides the delete as its cascade, one
operation with it, composed, regenerated on refresh and recomposed by the applier as a move's
is. An ambiguous link that could name the deleted document is never rewritten, and the
forecast says it was skipped for its ambiguity. Every link that named a removed document is
an entry of the change set, even where the path it named is refilled, so a backlink another
writer adds after planning is an entry the plan does not record: the apply is refused, and
the fresh plan rewrites the new backlink too or, for a delete saying neither flag, is left
unresolved naming its holder. The applier holds a resolved plan's delete to its link choice
from the set it computes again, reading nothing more, by the one rule planning resolves a
delete by: a delete forbidding the links naming its document whose plan records one, or one
rewriting them whose `rewrite_to` names no one document a link can be respelled toward where
the plan leaves the vault, is one planning leaves unresolved, so the plan is
`request/plan-invalid` (`transitions_disagree`, naming the deleted document); where the
vault moved since planning, the refusal's fresh plan answers for it instead.

**A wikilink rewrite reads the wikilinks naming its `old` the same way.** Its `old` is read
through the same door as the vault stands before the plan — the side every link's own
resolution is judged from, so the document meant is the one its author saw, wherever the
plan carries it — and its `new` where the plan leaves the vault, as a delete's `rewrite_to`
is. Where `old` names one document, the door reaches every link naming that document though
the plan changes nothing there, and every wikilink resolving before the plan to exactly it,
whatever its spelling and in body or frontmatter, is retargeted; where `old` names none,
the door reaches the place `old` spells — `old` with the document extension appended unless
it carries it, its leaf read by the document-path grammar's one rule for an extension — though no document stands there,
and every wikilink resolving to nothing, broken as link health judges it, that would resolve
to a document standing at that place, its keys read in the comparison key space and the
ambiguity-ignore set letting it in, is: `Old Note` repairs `[[Old Note]]`,
`[[Old Note.md]]`, `[[vault://Old Note]]` and a path-qualified spelling naming that place,
and `v1.2`, spelling `v1.2.md`, never repairs `[[v1]]`. Case and canonical spellings compare alike on every root, so `[[Old Note]]` and
`[[old note]]` are both repaired by `old note`. A wikilink already naming `new`'s
document after the plan needs nothing, a Markdown link is no wikilink, and a wikilink
naming several documents is never rewritten and the forecast says so. Each is respelled to
`new`'s document by the spellings a move's cascade writes, its embed marker, title and
anchor kept, and rides the rewrite as its cascade, one operation with it, composed,
regenerated on refresh and recomposed by the applier as a move's is; a wikilink the rewrite
retargets is its own, whatever a move or a delete of the same plan would do with it, and
is retargeted by one rewrite: where two select it, the earlier in plan order retargets it
and the later is left unresolved, naming the earlier by its identifier or its position. An
`old` naming several documents leaves the rewrite unresolved with the head of them before
the plan, its ambiguous end named `old`, a `new` naming several with the head of them after
it, its end named `target` — both ambiguous, it is answered for `old` — and a `new` naming none,
an `old` and a `new` naming one document, and a rewrite retargeting no wikilink each leave
it unresolved in words, so a rewrite of nothing never lands. Every wikilink the rewrite
would retarget that its cascade leaves as written is an entry of the change set, though
nothing it names changes, so a wikilink another writer adds after planning that the rewrite
would retarget is an entry the plan does not record: the apply is refused, and the fresh
plan's cascade rewrites it too. An authored `rewrite_link` names its document where the plan
leaves it and joins that document's batch with every cascade rewrite naming it, so no
rewrite respells a link another wrote; the link it names is its own, ahead of any wikilink
rewrite, move or delete of the same plan, which neither respells it nor selects the text
it writes, and a forbidding delete's backlink it respells is none; one matching no link of its syntax written `from`
there is left unresolved in words, as an edit whose text does not occur is, while one
matching a link the text layer leaves as written, or respelling one to what it already
holds, lands, its document found, and the forecast advises on what the text layer left.

**The resolution change set runs for every plan.**
Overlay entries replace exact stored path spellings; a comparison twin remains a candidate
unless its own path is changed. A filled candidate head subtracts standing overlay entries
through indexed equality seeks of `documents_path`, preserving twins without scanning their
comparison class.

Planning records the set: every link whose resolution the plan changes, and every link a
rewrite of the plan writes — a `rewrite_link`'s, a `rewrite_anchor`'s or one of a cascade's —
each with what its key resolves to from its holder's lineage source before the plan and
from its holder after it. Both sides are read on the request's one snapshot, the
store's documents with every target of the plan overlaid both ways — present before where a
document stands there before, present after where one stands after — so a store that has
already taken in a target the plan landed reads the same two vaults. A document stands
where a file's bytes decode as one, read from the plan's recorded states on both sides,
landed or not: a quarantined file is no link's candidate, so deleting or moving one records
no entry, its move generates no cascade, its delete is never refused for backlinks, a
`rewrite_to` or a wikilink rewrite's `new` naming one names no document, and a wikilink
rewrite's `old` naming one names none, so it repairs the broken wikilinks naming its place;
bytes that start or stop decoding change
whether a document stands though a file stands there throughout. A document the plan writes
is read from the bytes planning composed — a document a move carries unread from the links
the index holds for its source at the hash the plan carries, or from the file read whole at
that hash where the index does not vouch for them — and a moved document's links from where its
content stood before the plan, whether or not its bytes decoded there, so a relative link a
move breaks is recorded breaking. Every other link is
reached through the link index, by an equality seek of each key that could name a target
whose presence the plan changes or whose document it replaces, or the document a wikilink
rewrite's `old` names or the place it spells, and each distinct key
a chunk of links holds is resolved
once through link health's own head statement, cut at two rows past the targets it could
name: the work is the links the plan reaches plus the candidates they resolve against,
and a head seeks the members its class admits, never the ones the ambiguity-ignore set keeps
out. A key that could name a target or a place the plan reaches is resolved once per
judgment, its targets read off the overlay then, and held until the judgment ends — no more
such keys than the overlay names — so links naming two classes in turn read each class
once; any other key's head is two rows and is held only while consecutive chunks hold it.
The keys held for the judgment are held apart from the others, and each chunk's end sweeps
only the others — the last chunk's keys and its own — so what a chunk pays to drop what the
next will not reuse follows its own links, never the keys the overlay names.
A link held under several keys hands back each key's shared list of the places it could
name rather than a merge of them, and the change set reads each list once, so no link costs
more than its keys, however many documents a key could name. A
plan that changes no document's presence, deletes no document, writes no link and carries
no wikilink rewrite records nothing and reads no snapshot; a delete is read even where the
plan refills its path, since the document there is then replaced with every presence as it
was, and a file whose bytes start or stop decoding changes its document's presence. A link a move's cascade leaves naming a path the plan vacates and refills is an
entry too, naming that path on both sides, since the document there is not the one it
named. The forecast advises on the links the set leaves broken, makes ambiguous or
retargets, each side judged by link health's own verdict rule, so a link to an attachment
that comes to resolve to no document is recorded and not advised broken. The applier computes the set again, from the resolved plan alone and the job's
snapshot after its intake, and refuses on any difference: an entry the plan records that
the set does not hold as recorded is a failed condition, and an entry the set holds that
the plan does not record is an unrecorded one; the fresh plan records the set as it stands.
A resolved plan may carry a third kind of condition beside a file's content and a
change-set entry: an `address_resolution`, which repair's planner records for every link
a fix writes a value holding, saying that from the link's holder the address resolves as
recorded at the plan's after-state; an address a move-following or similarity fix replaces is recorded the
same way, alongside the new address. Only move-following carries the followed document's content
hash as an author condition. It is not an entry of the change set: the applier
never computes it again from the operations, and the comparison ignores it. The applier
instead checks it at the plan's after-state, in a preview and an apply alike, as one
judgment of the link index holding one probe per address resolution the plan carries,
each read from the holder's after-state path with every target of the plan at its
after-state; a plan carrying none reads nothing for it. An address that no longer
resolves as recorded is a failed condition, listed beside any failed change-set entry. A
refusal's fresh plan carries the refused plan's address resolutions as recorded, so a
re-send where the evidence changed is refused again and one where it holds applies. A
condition names no operation, so the fresh plan also carries the conditions of
operations it dropped or left unresolved, and may refuse on evidence for an operation it
no longer holds; the caller re-runs repair.
The host serves `move` through `Host::move_path`, `delete` through `Host::delete`,
`rewrite_wikilink` through `Host::rewrite_wikilink` and `repair` through `Host::repair`.

**The apply seam: how an apply is admitted, ordered and answered.** An apply is a
request-driven job whose outcome returns to its caller the way an explicit reload's does: the
reply rides in the job. The seam holds these invariants; which gate hold carries each is
bound by the applier's lifecycle tests.

- **Admission refuses only for a cause.** `Host::apply` raises the demand a read's hold
  raises, under ADR 0042's chain, and refuses at once with the code a read would carry where
  the entry stands on a cause: a park, withheld or lost trust, damaged derived state, an
  unknown vault, or a registration change holding the entry. Over an entry that serves reads
  with no reader standing, it asks for the reader again as a read does, and refuses with
  `host/reader-unavailable` where that fails too. Everywhere else it queues the
  apply at once and returns a `PendingApply`, with no settle wait: over an entry taking in a
  change, the apply's own intake derives those facts; over an entry that is unattached,
  attaching from unattached, or releasing for idleness, the apply waits behind the attach its
  demand owes, so a write never refuses because its vault went idle. Over a free claim the
  apply takes it at admission. The host call blocks no longer than admission.
- **Applies queue on the entry, ahead of routine derivation only.** Each entry keeps a
  first-in, first-out queue of admitted applies beside its claim. A reconcile turn holds the
  claim through much of any edit stream, so refusing an apply while the claim is held would
  hand every writer a retry. The
  queue's head takes the claim before the next reconcile
  turn or maintenance leg would begin, and never ahead of an attach, a recovery, a rebuild,
  a detach, or a reload's leg, because each of those owes work
  an apply's intake does not do. Nor does it take the claim ahead of a reload that was waiting
  before the apply was asked. Applies run in the order they were admitted, so operations
  planned inside the registration's serialization plan against a determined predecessor. The
  queue is the producer the claim's slot carrier (`crates/norn-host/src/lifecycle/claim.rs`)
  was kept for. Queued applies are demand, so no idle detach begins over their entry; an
  explicit reload refuses while any are queued or one runs; and
  `vault unregister` and `vault set` refuse as held while an apply is queued or running.
- **An apply runs only over a store fit to plan against.** It takes the claim only where a
  reader stands, no damage is known — damage a read carried to the claim is published, with
  the rebuild it owes, before any apply takes it — and the entry is attached and trusted. Its
  first step drains the watcher once, then derives, as its own commit and publishing as a
  reconcile turn does, exactly the facts delivered by then, and it takes in none after that
  until its changeset commits. It then takes the request's one snapshot and plans its operations,
  or checks its resolved plan's states and conditions, against it and the files. That
  snapshot is the job's one read handle, minted the first time anything the job does asks
  for it: planning matching a `where` target or reading the link index for the plan's
  resolution change set, the applier's check reading it again — a resolved plan sent back
  plans nothing, so its check is the first to ask — or the fresh plan a refusal resolves,
  which reads the links the vault as it stands now makes it reach. A change set reads the
  index only where the plan changes some document's presence, deletes a document or rewrites
  a link, as a link rewrite, a wikilink rewrite or a cascade, so a job none of whose plans
  does any of these, and which matches no `where` target, mints none. Planning matches and
  records the set on it, the applier computes the set again on it, and it is given back
  before the changeset commits. No commit
  lands in the registration's store between that snapshot and the apply's changeset, so the
  changeset builds on exactly the state the apply read. From planning to its changeset the
  entry stays `Ready`, since it has derived every fact it has taken in and an in-flight write
  must not serialize the read surface: a read meanwhile answers the state before the apply.
  A change made meanwhile is not yet seen, as under a maintenance leg, and an apply that
  ends with facts waiting hands on to the reconcile they owe unless the next apply takes the
  claim. A preview takes its one snapshot the ordinary way and takes no claim. An intake that
  finds the store damaged, or during which a read met damage and carried it to the claim,
  answers the apply not applied, with the cause, and leaves the rebuild to run. The apply's
  own leg asks whether the entry's maintainership still stands before its snapshot, as every
  leg over the coverage asks at its start. A lock found replaced, or one whose standing cannot
  be read, ends the leg there with nothing planned, published or committed: the entry answers
  it as it answers a failed turn, and the apply not applied with the cause that publishes.
- **Every queued apply is answered once.** Every publication of a cause admission refuses
  for — lost trust, damage, an attach that failed, a park — and every release that re-arms
  nothing, a leg's unwind cleanup and the host's destruction among them, answers every queued
  apply not applied, with the cause it publishes. An idle release that finishes with applies
  queued re-arms the attach their demand owes and keeps the queue. So no apply pre-empts an
  owed recovery or rebuild, none runs over a store known to be damaged, and none waits on an
  entry nothing will serve.
- **The outcome.** `PendingApply::wait` blocks until the outcome, with no host-level bound:
  applied, which names whether its changeset committed or the entry is healing from what the
  paths hold; interrupted, naming the targets that landed and what a force let through in
  them; refused by a check, with a fresh
  resolved plan, or with none where the vault's root identity does not match; not applied,
  with a lifecycle cause or the I/O failure that stopped it before any target landed; or
  unknown. Every outcome given after planning carries the resolved plan, so a caller that
  sent operations can finish an interrupted apply by re-sending it. Client-facing timeouts
  are the serving layer's. Dropping `PendingApply` is how a caller stops waiting: the job
  ignores the failed send and finishes.
- **An unanswered apply is answered from its progress.** A worker unwind or a supersession
  can drop the reply without an answer, so each apply keeps a progress record its waiter reads
  when that happens: the job sets the resolved plan in it once planning finishes, and marks it
  publishing before its first publication. Dropped before publication, the apply is not
  applied and no document is written; the answer carries the cause an unanswered reload's
  would, and shadows it staged are left to the shadow home's sweep. Dropped after publication
  began, the outcome is unknown: it carries the resolved plan and says some targets may have
  landed, and re-sending that plan finishes them. It carries no landed list, because an
  unwind between a rename and the record's update would make one wrong.
- **Teardown answers what has not published and lets publication finish.** A park and the
  host's destruction answer every queued apply not applied at once, with their own cause, and
  never wait for one, as no teardown waits for a read. A running apply that has not begun
  publishing stops at its next epoch check, removes its shadows and answers the same. One that
  has begun publishing finishes its publication and its changeset before its leg ends: publication is a rename or an unlink per staged target, and finishing it leaves an applied plan
  where stopping would hand a routine park's caller an interrupted one to re-send.

The implementation settles what those invariants leave open, in `crates/norn-host/src/apply.rs`
(the verb's handler), `crates/norn-host/src/lifecycle/apply.rs` (the queue, the progress
record and `PendingApply`) and the apply job in `crates/norn-host/src/lifecycle.rs`:

- **One entry point, one handle.** `Host::apply` answers both modes with a `PendingApply`. A
  preview's handle holds its answer already: the preview takes an ordinary read hold, plans on
  the ground the entry's coverage recorded — the covered root, the identity it proved at
  installation, the roots the walk skips and the declaration the store pins — and writes
  nothing. The ground is recorded with the entry's declaration and read without I/O under the
  gate hold that establishes the preview's snapshot, which carries it, so the preview takes the
  gate no more once its snapshot stands; a preview and an apply each ask the filesystem whether
  the root still stands there before planning, outside any gate hold, and a root replaced since answers
  `vault/root-changed`.
- **Every preview ends in the applier's judgment.** Operations are resolved first, as an apply
  resolves them, and the plan they resolve to is judged as a resolved plan sent directly is, so
  a composed result the schema refuses previews as `vault/plan-refused`. The applier's own
  checks run over the resolved plan — the root identity, every target at its before- or
  after-state, every condition, the operations recomposed, the schema — and then the write
  kernel's own staging judgment of every written target in publication order, its descent
  through no link included, so a target beneath a folder since swapped for a link refuses in
  a preview as staging refuses it in an apply; all of it reads the vault and stages nothing.
  Preview judges the plan, not the environment's capacity to write: an unusable shadow home,
  a read-only filesystem, or exhausted space can still refuse apply. Where those checks
  allow staging, the preview answers the same plan and its forecast; where they would
  not, the preview answers what the apply ends in — a refusal, a fault in the plan's shape, or,
  where the checks cannot read the vault, `vault/write-failed` with the plan. The previewed
  plan passes the same plan checks. A plan an interruption left part-landed previews as itself.
- **A failure planning cannot get past answers what a read meeting it carries.** A root that
  no longer stands answers `host/apply-not-run` with the refusal a read carries once the
  watcher reports the root's coverage lost; a root that stands and cannot be read while
  operations are planned, with trust withdrawn for the environment's refusal, as the entry's
  own walk publishes it. A store that
  refuses the apply's snapshot answers `host/read-failed`, or, where it is damaged, the job
  publishes the damage with its rebuild and answers not applied with it.
- **A queued apply holds the demand admission recorded** until the job running it takes it off
  the queue, which is what makes it demand to the idle reaper and to a release's re-arm.
- **Admission takes the claim from routine derivation not yet running.** Over a reconcile turn or
  maintenance leg that is scheduled and has not begun, the apply is scheduled in its place; the
  superseded job, where it is already in the channel, holds the queue slot until it arrives, runs
  nothing, and sends the apply. A leg holding the claim hands it to the queue's head at a turn's
  end, before a maintenance leg begins, and wherever it ends free, unless a reload asked before
  the apply waits for it; that reload takes the claim first. So under a sustained edit
  stream a queued apply runs within one turn while the entry stays trusted; a turn that ends
  over a watcher overflow withdraws trust, and that publication answers the queue instead.
- **The one snapshot is the store's reading under the claim.** The planner reads the files, so
  the snapshot is the store as the claim holds it — no other writer commits until the apply's
  changeset — and the answer crosses inside a `VaultAnswer` under that reading and `Ready`.
- **An unanswered apply's cause is the entry's published demand**, rendered as a read refused
  over it carries it. The unwind's cleanup reads it once it has published over the entry and
  answers the apply there, so a caller that asks later is answered with that cause.
- **The heal is the paths the plan touched**, taken in as facts — a landed removal as a removal,
  every other path as a change — which the job hands on to the reconcile.
- **A queued apply is answered where the cause is published: at the end of the gate hold
  that publishes it.** A hold that ends with the entry out of service, parked or untrusted
  answers every apply still queued not applied, with that cause, and gives back each one's
  demand; admission refuses on the same predicate. A hold that ends with the entry serving
  reads, free, over its own coverage and with no reader standing — a publication whose mint
  failed — answers each with `host/reader-unavailable`, as a read there is refused. A release that ends unattached with
  nothing re-armed answers the queue with `unattached`; a leg's unwind leaves its answer to
  the unwind's own publication, which follows the release. The host's destruction answers
  with the teardown each entry then publishes — releasing coverage, or unattached.
- **A rebuild publishes the damage it resolves until it ends**, so no apply queues behind
  one: admission refuses it with the damage.
- **Damage a read carried under a claim is published at the leg's next turn end**, with the
  rebuild as the work the claim goes on to, whether the leg would have ended, taken another
  turn, or handed on to maintenance or an apply.
- **The epoch check that stops an apply is the one before its first publication.** The leg
  asks whether it still stands and records the publishing mark in the same gate hold, so a
  teardown either comes first — every shadow is removed, nothing is published, and the
  apply answers not applied with the teardown's cause and its resolved plan — or comes
  after the mark, and the apply finishes and answers what it did.

Four contracts inside that flow carry weight:

- **Check and stage everything, then publish.** No target is published until every
  target's state and every condition holds, no composed result introduces a schema
  violation an unforced plan refuses, and every written target, a create included, is staged as a shadow. A refusal in that
  phase publishes nothing. A plan refuses exactly the schema violations it introduces: each
  composed result is judged by the derivation's own judgment and refuses each violation
  whose identity — kind, field, offending value and combined constraint — no document it was
  composed from held, every schema finding whatever its severity, a link's health never. A
  carried result is judged again at its destination on its frontmatter — against the schema
  rules and the field declarations, though a declaration's finding cannot change with the
  path — where some rule's `match.path`, `exclude.path` or `allowed_paths` reads where a
  document stands: its bytes are the document's own, so every other finding is the same
  wherever they stand, but
  the same bytes can breach a rule at one place and not another, and a combined constraint
  that changes under a held value is a violation the move introduces. It is judged from the
  store's projection of its frontmatter where the index vouches for it and from its bytes,
  read whole once, where it does not; a folder move's re-judgment costs the documents it
  moves times their projections' size, its rule work on the logical rule counters.
  Publication is still a window: a crash, an I/O failure, a create
  whose name another writer took after staging, or a foreign edit reaching a target after
  its staging can stop it part-way, and the apply report names every target that landed. A
  foreign write between a target's final verification and its rename is overwritten, the
  write protocol's stated residual race. Each publication act is recorded in the own-write
  ledger as it lands, ahead of the folder sync behind it, so the watcher's report of the act
  is known as the applier's own however long the sync takes. The entry stands until it
  expires, so a second report of the act, which FSEvents can deliver, is known too; a report
  that finds the path changed from what was published ends it. On a root that folds case a
  repeat report of a published file is known only where the folder still stores the
  published spelling, so a foreign case-only rename after the act is delivered. A move interrupted between its
  legs leaves both names holding the document. A folder the removals left empty that cannot
  be removed is left: the plan is still applied, the report's removed folders omit it — the
  wire names no failure for it — and a re-send empties it again.
- **Re-applying finishes a resolved plan.** A target at its after-state, absence included,
  is landed, not drifted, so re-sending a resolved plan a crash or an I/O failure
  interrupted completes it with no journal and no rollback. A move's source found absent
  while its destination is not at its after-state was removed by another writer: that is
  drift, and the move is unresolved. An attempt that stops after
  it published a target is interrupted, not refused. Confirming another writer's
  completed target does not make this attempt interrupted. A check that stops it
  before any publication answers refused, or write-failed for an I/O failure;
  both report the original plan's targets already at their after-states.
  A stopped publication confirms the remaining targets without publishing them,
  so a completed suffix belongs in both the report and the changeset. An
  uninterrupted apply commits one changeset to its registration's store, so a read there
  sees the whole state before or after it. Re-sending operations is a new change.
- **Write-through.** The worker composed the post-state, so the increment writes it —
  database updates scoped to the blast radius, marked composed. The applier holds no byte of
  a document between staging and publication, so the memory bar holds for a vault-wide
  plan; the changeset therefore reads each landed document back through the anchored read
  and derives it by the one derivation every heal runs, only where its bytes still hash to
  what was published, which is the composed post-state byte for byte. A path the plan left
  absent dies unless the tree lists a document at exactly its spelling, so a case-only
  rename's retired spelling dies on a volume that folds it into the new one. A left-absent
  path that holds no row but holds a quarantine finding — a quarantined file the plan removed
  or moved — is vacated instead: the same changeset ends that finding and records no
  tombstone, because the heal never tombstones a place whose bytes never decoded, so the
  store equals a build from zero the moment the apply lands. A path another
  writer changed between publication and the changeset is left out, and the watcher reports
  it, because the own-write ledger's entry names what was published rather than what the
  path holds. Confirmed targets contribute write-through effects even when this attempt
  publishes nothing and refuses.
  If that changeset fails, the outcome retains the original target paths for healing,
  independently of the fresh plan, which drops completed operations.
  The bar is **mark-invariance**: the same changeset reads the same derivation
  counters whether it is marked derived or composed. The one counter that names a
  computation is the canonical-JSON projection of supplied frontmatter, which is storage
  encoding rather than recomputation and runs the identical code path under both marks — so
  the bar binds on the counters that could differ. The counter lane holds the write-through
  to a **per-target read budget** as well: each file a plan touches is read a pinned number
  of times by each protocol that reads it — planning, the recomposition and the read-back
  through the anchored read, staging and publication through the write kernel — for what the
  plan does to it, each staged shadow is read once, and no file the plan does not touch is
  read. **Spelling confirmation follows the targets, not the folder:** on a folding root
  whose volume answers stored names, planning's two reaches of a fresh replacement and
  staging's and publication's spelling checks are a fixed number of stored-name queries
  per target and read no directory entry, so N replacements cost the same in a folder of
  any width. A root that distinguishes case asks nothing. The `folding_cost` counter suite
  pins that cost on the focused PR macOS job and the full-regression macOS folding-root
  counter job, with its distinct-root control in full regression on Linux, crossing 32 and
  128 targets with 256 and 2048 total siblings, and
  excludes normalization probes
  and watcher-thread echoes. A folding volume with no stored-name answer reads listings
  instead, which is O(siblings) per confirmation and outside this bar. The bar covers
  fresh replacements, not every operation kind or interrupted-plan reapplication.
- **Refuse-and-refresh.** Detected drift refuses and returns a fresh resolved plan and its
  forecast; the fresh plan's before-states are the compare-and-swap its apply rides. It
  drops operations whose targets all landed and re-resolves only operations none of whose
  targets landed; an operation part-landed, one that no longer resolves (a move whose
  destination is no longer absent among them), one requiring an unresolved operation, and
  one touching a file an unresolved operation touches, since operations on one file stand
  or fall together — each directly or through others — are listed as unresolved for the
  caller. Hashes cannot tell whether a drifted
  target already carries the plan's change, so the forecast marks every drifted target and
  applying the fresh plan is the caller's decision. Auto-rebase on drift is deliberately
  rejected: a changed world deserves a re-plan.

---

## Where the contracts live

- **This document** — the invariant spine, the crate map and its membership rules, the
  dependency allowlist, the boundary invariants, and the runtime topology and flows.
- [`decisions/`](decisions/) — qualifying durable decisions and their rationale, indexed in
  [`decisions/README.md`](decisions/README.md). Admission and lifecycle are governed by
  [`AGENTS.md`](../AGENTS.md); task evidence and current system contracts live elsewhere.
- [`glossary.md`](glossary.md) — canonical project-specific language, organized by concept
  rather than by the task, ADR, or contract that introduced it.
- `.github/workflows/` — the CI lanes: ordinary functional PR/main coverage and focused
  native contracts in `ci.yml`, full nightly/manual regression in `regression.yml`, and
  the hour-long serving soak in `serve-soak.yml`, a scheduled canary on changed main and a
  dispatch on an exact candidate, whose job records its identity, outcome and
  measurements as evidence through `.github/scripts/serve-soak.py`. Lane tables and workflow guards hold ignored fault, audit, counter and memory
  cases to their adopters. Every PR and full-regression suite step runs through
  `.github/scripts/flake-tripwire.sh`, which matches a failing run's output against the
  ruled-on entries in `.github/flake-ledger` and writes each match into the run as an
  annotation and a job-summary block. It changes no verdict and retries nothing: what it
  removes is the rerun that leaves a second occurrence unrecorded. It also names which bound a
  failed wait breached, from the wait's own rendering: a probe-bound breach is a reading of
  a runner that starved the probe, a non-qualifying evidence source for that run, and a
  work-bound breach with no probe-bound breach behind it reopens a class-A ruling. A run
  that breached both is not cleared by its starved probe: the work-bound breach is its own
  reading, so the run's class-A annotations and summary blocks all say it is not a
  non-qualifying evidence source.
