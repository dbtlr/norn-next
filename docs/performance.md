# Measure the runtime baseline

The baseline runs twelve search, get, and write workloads through the current
production host and an isolated legacy daemon. It preserves raw observations,
known-answer fixtures, executable identity, and a self-contained HTML report.

These measurements describe the selected workflows. They are not acceptance
thresholds, correctness oracles, CLI measurements, or long-duration leak tests.
During a from-zero build, a read can run as soon as the data it needs
is complete and trustworthy. The baseline uses the same admission rules in an
opt-in integration-test worker, which adds no product dependency or API.

Compare the same known answers, fixtures and timing boundaries on both
builds. Pair elapsed time with work counts. A query can return identical
rows while scanning the entire vault. Change an acceptance limit only by
a reviewed edit that explains why the new limit is appropriate. Recent
measurements never reset it automatically.

## Build and run

Use Linux, Python 3.11 or newer, Rustup, and an installed legacy Norn 0.48.3
binary. The resource collector reads the subject process's own `/proc` entries.
Choose an output directory outside the repository, with a short absolute path
so the private Unix socket fits the platform limit. Keep other builds and
benchmarks idle while collecting timings.
The build helper also requires its target directory, receipt and receipt log
paths to resolve outside the repository. It rejects an in-tree path before
creating outputs, so generated artifacts cannot change the source digest.

Set the output home and the actual legacy executable, avoiding a version-manager shim:

```sh
PERF_HOME="$HOME/norn-performance"
LEGACY_NORN="/path/to/legacy/norn"
```

Build with the compiler pinned by `rust-toolchain.toml`:

```sh
python3 scripts/performance/provenance.py \
  --target-directory "$PERF_HOME/build" \
  --receipt "$PERF_HOME/current-build.json"
```

The receipt binds the executable hash to Cargo's declared optimization profile,
compiler version, source identity, and build command. The build removes
environment overrides for Cargo profiles and explicitly pins the compiler,
disables wrappers, and sets the highest-precedence Rust flags to empty. The runner rejects a
changed executable or a profile other than optimization level 3 with debug
assertions disabled. The receipt hashes all nonignored source files before and
after compilation. A changed source tree requires a new receipt before running.
Cargo configuration files, including files outside the repository, are recorded
by hash and checked again before execution. Build and incremental environment
overrides are removed. Builds have a 30-minute timeout and stream diagnostics to
the receipt's `.cargo.jsonl` and `.cargo.log` siblings, preserving partial output
on failure. Metadata commands have a 30-second timeout.
The report distinguishes executable source identity from runner identity and
states whether the build checkout was dirty. A test target retains its development
dependency features; the receipt records them separately from a shipping binary claim.

Run the first baseline:

```sh
python3 scripts/performance/baseline.py \
  --current-build "$PERF_HOME/current-build.json" \
  --legacy "$LEGACY_NORN" \
  --output "$PERF_HOME/run-001"
python3 scripts/performance/report.py "$PERF_HOME/run-001"
```

The default scales contain 300, 2,000, and 10,000 background documents, plus
fourteen probes. Each operation has five warmups and 25 measured calls in each
of two fresh process runs. Engines run serially, with their order reversed in
the second run. Use `--sizes`, `--samples`, `--warmups`, and `--repetitions` to
change the matrix. The realistic generator requires at least 300 documents in
this workload.

Reuse the exact first-run fixtures after building another current revision:

```sh
python3 scripts/performance/baseline.py \
  --current-build "$PERF_HOME/current-build.json" \
  --legacy "$LEGACY_NORN" \
  --fixtures "$PERF_HOME/run-001/fixtures" \
  --output "$PERF_HOME/run-002"
python3 scripts/performance/report.py "$PERF_HOME/run-002"
```

Add `--loading operator-prefix-public` to take the public first Get and first
Find on the current worker's caller thread while it attaches. This mode needs a
worker built with the `induced-failure` feature: build it with
`provenance.py --startup-profile`, and pass that build's receipt as
`--current-build`. A worker built without the feature refuses the mode. The
legacy daemon starts as usual. The worker writes both answers to
`loading-checkpoints.json` in each run's work directory. The runner checks each
served answer against the fixture: an early Get may read link resolution, link
health and findings as still loading, and every other part must match exactly.
Each answer's
`first_answers` sample records `query_host_ns`, its disposition and where it
was read from. `early_step` names the build step that admitted an early answer,
and `canonical` marks a canonical read. The sample also records the pull-ahead
evidence the build had spent by then.

The runner checks the frozen tree digest before copying it. This avoids treating
a generator revision as a runtime change. Output directories must be new;
partial and failed runs remain available for diagnosis. Report generation
refuses incomplete or missing samples. No schedule is activated by these commands.

## Workloads

| Workload | Independently checked result |
| --- | --- |
| Rare text | Exactly one planted document |
| Common text | 25 unique matching documents from the complete candidate set |
| Missing text | No documents |
| Filtered text | All fourteen documents under `bench/` |
| Metadata query | First 25 active documents under each implementation's path order |
| Small get | Complete body of about 2 KiB and its two frontmatter fields |
| Large get | Complete body of about 48 KiB and its two frontmatter fields |
| Section get | The known `Details` section within the large document |
| Field update | A new value each time, confirmed by a get and an independent file check |
| Create | A fresh explicit path, exact authored bytes, and immediate get |
| Rename | Alternating paths with no backlinks; old path absent, destination bytes preserved, and new get succeeds |
| Hub rename | Alternating paths with ten backlink rewrites, checked on disk |

The background uses `norn-fixtures`' realistic shape at seed 7, with document
count varied independently and symlinks disabled. The controller plants unique
query tokens and metadata partitions. Probe documents use explicit paths and
an empty schema. Legacy's unknown-field advisories therefore remain part of its
write response; neither implementation enforces additional schema constraints.
Creates add the same bounded number of documents to each engine's run.

## Measurement boundaries

- The current side uses `Host<ProductionEntryOps>` through a persistent JSONL
  worker. It reuses the existing attachment helper: 128-row/chunk bounds, one
  lifecycle worker, native watching, and 50 ms watcher polling.
- The legacy side uses its warm Unix-socket MCP daemon. Dedicated XDG cache,
  configuration, data, and state directories isolate its socket, store, audit
  log, and background sweep. The daemon identity must match the spawned PID.
  `HOME` stays unchanged. Inherited `NORN_` variables are removed from both
  subjects; only runner-issued root/token values and the explicit legacy
  `NORN_CACHE_CHANNEL=dev` selection are supplied. No live vault or existing daemon is contacted.
- Round-trip latency includes the request, server work, response serialization,
  transport, and controller decoding. Current host-only latency stops before
  response serialization and is retained as a separate diagnostic.
- Legacy MCP includes text and structured representations of its response;
  current uses a development envelope with counters. These transport costs
  differ. The legacy binary hash and daemon build ID identify the installed
  application, but its original compiler and build flags remain unknown.
- Text queries use isolated whole words with known candidate sets. Legacy
  performs substring matching, path sorting, and an exact count. Current uses
  ranked lexical search and bounded pages. Equal candidates do not imply equal
  ranking, features, or internal work. The worker explicitly selects lexical
  search, so vector/fusion candidate-depth limits do not apply. Unexpected
  current read advisories fail the run; each sample preserves advisory data.
- Get probes check complete bodies and frontmatter. Additional facets differ.
  Legacy section responses include the heading line and document context;
  current returns heading metadata and section body separately.
- Write timing ends at the applied reply. A separate write-plus-readback
  measurement includes the confirming get. Filesystem assertions are outside
  those clocks. A partial write, stale readback, or missing backlink fails the run.
  The controller reads set/move source bytes before timing; these are warm-file
  workloads on both engines. Creates and backlink rewrites are checked as bytes,
  without newline normalization.
- Startup ends at the first validated common-text query, because a protocol
  hello can precede lazy indexing. Every process starts with fresh derived
  state. OS filesystem caches are uncontrolled; this is not cold-disk latency.
  Current host setup is recorded separately. It includes case detection,
  construction, and acquisition of the shared test-watcher lease, which can
  wait behind another test.
- RSS and peak RSS come from the subject's own `VmRSS` and `VmHWM`, avoiding
  inherited parent high-water readings. They include native allocations and
  allocator retention. The generator, controller, and legacy child sweeps are
  excluded. Short-run RSS growth does not establish a memory leak.
- SQLite counters describe statement work but do not count every operation
  inside FTS virtual tables. Pair their size curves with clock measurements.
- Warmups remain in the raw evidence but are excluded from distributions.
  Outliers are retained. p95 is descriptive at the selected sample count;
  report differences need repeated qualification before an optimization claim.

### Profile a statement by its steps

Before changing a slow statement, read what it costs in SQLite virtual-machine
steps. `norn-db` counts them per statement (`vm_steps`), and the store's
snapshot counters report them beside full-scan steps and sorts. A step count
is the logical counter a statement's clock is paired with: it shows whether a
change removed work or only moved it, and it does not drift with the machine.
Report steps beside every timing claim about a statement.

## Evidence and checks

`run.json` records identity, environment, completion, and any failure.
`binaries/` holds the exact executables used, preventing later builds or installs
from changing a running comparison or removing its reproduction inputs.
`samples.jsonl` records every warmup, measured call, resource reading, and
verification outcome. `fixtures/` holds immutable sources and manifests.
`work/` holds each independent copy, example requests and responses, and daemon
logs. `summary.json` records distributions, per-process medians, and counters.
`report.html` is self-contained and contains no local filesystem paths.

## Attribute startup cost

The startup experiment reuses the frozen corpus and known-answer reads. It runs
each fresh process through its first validated query, closes it, then restarts
over the same derived store. No writes are part of this experiment. The second
start is a **cache-warmed existing-index restart**: the intervening equivalence
audit reads every source document and the derived store. A cold-cache restart
is a separate experiment.

```sh
python3 scripts/performance/provenance.py \
  --target-directory "$PERF_HOME/build" \
  --receipt "$PERF_HOME/startup-standard.json"
python3 scripts/performance/provenance.py \
  --startup-profile \
  --target-directory "$PERF_HOME/build" \
  --receipt "$PERF_HOME/startup-build.json"
python3 scripts/performance/startup.py \
  --current-build "$PERF_HOME/startup-build.json" \
  --control-build "$PERF_HOME/startup-standard.json" \
  --fixtures "$PERF_HOME/run-001/fixtures" \
  --output "$PERF_HOME/startup-001" \
  --batches 128 512 1024 --repetitions 3 --timings both
python3 scripts/performance/startup_report.py "$PERF_HOME/startup-001"
```

The profiling build enables the existing `induced-failure` harness feature.
Its timing recorder is disabled until the worker explicitly arms it. Use
`--timings both` to compare timing on and off with the same executable, or
`--timings off` for a clock-disabled control. `--control-build` additionally
interleaves a standard build from the same source without the host feature,
separating feature and job-tail costs from timing-recorder overhead. Inherited fault environment
variables are removed by the adapter. These builds are measurement subjects,
not shipping-binary performance claims.
Both worker variants retain the store/database development dependency features;
the standard variant omits the host's additional feature. Compare the
observed-Ready column for a common boundary across those two builds.

To compare revisions, build a standard worker in the baseline checkout with
that checkout's `provenance.py`. Add both reference arguments to the startup
command, keeping the candidate's `--control-build`:

```sh
python3 scripts/performance/startup.py \
  --current-build "$PERF_HOME/startup-build.json" \
  --control-build "$PERF_HOME/startup-standard.json" \
  --baseline-build "$PERF_HOME/baseline-standard.json" \
  --baseline-source "$BASELINE_SOURCE" \
  --fixtures "$PERF_HOME/run-001/fixtures" \
  --output "$PERF_HOME/revision-001" \
  --batches 128 --repetitions 4 --timings both
```

The baseline receipt must match its own checkout and executable. Both source
trees must remain unchanged until measurement ends. The report names every
build's source and executable hashes. Compare `baseline` with `standard` for
revision changes; compare the candidate's profile variants to assess timing
and feature overhead. Use an even repetition count to balance variant order.
Every variant uses the same frozen source fixture and
persisted-state audit. A baseline with a different store schema needs a
compatible audit before this runner can compare it.

The experiment varies changeset size while keeping the store page at 128 rows.
Existing suites retain their original policy. Each configuration runs serially;
size and batch order rotate between repetitions. Record CPU and main-process RSS
alongside the elapsed clocks. The worker waits for the startup job's bookkeeping
to finish after observing `Ready`, and reports both boundaries separately:
`attach_ns` and `observed_ready_ns` end at observed readiness;
`startup_complete_ns` additionally includes the feature build's bookkeeping wait.
The worker and the host test readiness helper poll every millisecond. Readiness
probes read the entry's published state under its gate; they do not query the
store. Other bounded test waits retain adaptive backoff up to 50 milliseconds.

Timers report inclusive elapsed time and call counts. Parent and child times
must not be added together. The top-level breakdown partitions document planning,
row and index writes, link-health maintenance, commit, other increment work and
remaining startup time. Document-row timing includes parameter preparation and
SQLite triggers, including FTS; it does not isolate FTS alone. Watch installation
and synchronization are caller intervals, and background watcher work can overlap
them. The worker rejects unknown or unfinished timing evidence through the runner.
Nested link-health timings separate candidate resolution, link reads, finding
discards, and finding writes. Preparation scopes distinguish compiling or
retrieving SQL statements from executing them. The finding metadata scope
includes its generation update and schema-fingerprint read.

A fresh profiled build must read each document once. The runner rejects a cell
whose `document_opens` differs from the document count plus one, the single read
of the vault's declaration.

After the first validated query, the runner records database, WAL, and shared
memory file lengths while the worker remains open. These readings are outside
the startup clock. They are file lengths at that boundary, not peak disk
usage or allocated filesystem blocks.
Clean shutdown is timed separately, including process exit and controller
cleanup. The validated lifecycle runs from process launch through all
known-answer reads and shutdown. The persisted-state audit follows that clock.
Report both alongside startup when a change can defer checkpoint work until
after readiness.

After each process closes, the runner checks every document hash against the
fixture and compares normalized semantic store contents across configurations.
An unchanged restart must preserve the store epoch and write generation, and
the profiling build must report no recovery, rebuild or document derivation. Raw
samples retain the full phase hierarchy and logical work counters. Results are
diagnostic observations; elapsed-time thresholds do not enter PR gates.
After a verified fresh/restart pair, its disposable vault and derived state are
removed. Each run retains one frozen corpus, all executables, runner sources,
audit evidence and logs, so accumulated work trees do not bias later cells.

Run the focused harness checks:

```sh
python3 -m unittest discover -s scripts/performance -v
cargo test --locked -p norn-host --test performance --features induced-failure --no-run
```

The second command compiles the explicit measurement target. It has
`harness = false` and `test = false`, so ordinary suite execution does not run
it and it claims no ignored CI test lane. The baseline runner invokes its
`generate` and `serve` modes with issued roots and tokens. The profiling build
also exposes `audit`, which reads the closed store through its owning crate.
PR and full-regression workflows explicitly lint the profiling target and run the Python
checks without executing a benchmark or requiring the legacy binary.
Its functional trial can use one scale, one warmup, two samples, and one
repetition before collecting a full baseline. Measurement records require an
independent validity review and a separate reproduction.

## Record a timing run

The record mode measures one engine and writes one flat record of metric rows,
so a scheduled job can keep a timing history of current main and notice a
regression before a release. It measures only the current engine, or only the
legacy engine, and no comparison runs inside it.

Build the profiling worker, which carries the public first-open mode and the
startup work counters, then record:

```sh
python3 scripts/performance/provenance.py \
  --startup-profile \
  --target-directory "$PERF_HOME/build" \
  --receipt "$PERF_HOME/record-build.json"
python3 scripts/performance/record.py \
  --current-build "$PERF_HOME/record-build.json" \
  --fixtures "$PERF_HOME/record-fixtures" \
  --output "$PERF_HOME/record-001"
```

The first run generates each missing fixture size in `--fixtures` with the same
generator and probes as the baseline, moving it into place only once complete. Later runs check the frozen digest and reuse
the bytes unchanged. The defaults are 2,000 and 10,000 background documents
(2,014 and 10,014 with probes) and three fresh processes per size. Each warm
operation runs five warmups and 400 measured calls. Writes also exclude their
first 200 calls, which carry the one-time page-split cost after a from-zero build.
`--processes`, `--samples`, `--warmups` and `--write-payoff` change these numbers.
The timing recorder stays off; the feature build is a measurement subject, not a
shipping-binary claim.

Each current process attaches a fresh copy of the fixture and issues the public
first-open Get and Find as attachment begins. The parent releases each first read
when its answer arrives and validates both against the authored fixture after
Ready, so validation never delays the second read. The worker's clocks start when
it adopts the vault:

| Metric | Meaning |
| --- | --- |
| `first_get`, `first_find` | Worker clock when the first whole Get and the first metadata Find return a served answer. A refused first read is `unavailable` and has no value. |
| `ready` | Worker clock when the caller first observes Ready. |
| `warm.<operation>.median`, `warm.<operation>.p95` | Round-trip latency of the twelve baseline workloads, each answer verified as in the baseline. |
| `work.<counter>` | Startup work: documents derived, document opens, changesets applied, links judged, findings written and discarded. |
| `work.bytes_written` | Bytes the worker passed to write calls through startup, less its own measurement output. |

Clocks take the median across processes. A warm operation reports the median of
its per-process medians and the median of its per-process p95 values. A counter
must be equal in every process; a disagreement is recorded as `unstable` with each
value in the note. Watcher polls and checkpoint retries are not recorded, because
they follow timing rather than work.

`--engine legacy --legacy "$LEGACY_NORN"` records the installed legacy daemon over
fixtures a current run already generated: `ready` is its hello-to-ready time,
`first_query` is spawn to the first validated common-text search, and the warm
operations match. Legacy reports no first reads and no counters.

`record.json` holds the run identity (commit, executable hash, compiler, start
time and load), the parameters, each size's fixture tree digest and the rows. A
legacy record also keeps each process's measurements as `process_evidence`, so
single-process records can be summarized together. A failed run keeps its
failure and no rows. Worker logs remain under `work/`; vaults and stores are removed after
each process.

### Keep a timing table

`timeline.py` keeps a tab-separated table with one row per metric and run:

```sh
python3 scripts/performance/timeline.py append "$TABLE" "$PERF_HOME/record-001/record.json"
python3 scripts/performance/timeline.py skip "$TABLE" --commit "$COMMIT" --reason "another build is running"
python3 scripts/performance/timeline.py compare "$TABLE"
```

The columns are `run_at`, `commit`, `build_sha256`, `compiler`, `documents`,
`metric`, `value`, `unit`, `status`, `load_start` and `note`. Only a completed
record is appended. A skipped run is one `run` row with status `skipped` and its
reason, so a gap stays visible. Keep one table per engine.

`compare` reports on the latest run. A skipped latest run is reported alone; the
measured run before it was reported on its own night. Otherwise it reports:

- any metric that is `unavailable` or `unstable`;
- a work change: any counter that differs from its last measurement in an earlier
  run, so an unstable night in between does not hide a change. Between
  two commits, or two executables of one dirty commit, it is a change in work; for
  the same commit and executable it is reported as nondeterministic;
- a sustained clock shift: the latest three measured values are each at least 1.2
  times, and at least the floor above, the median of up to seven measured runs
  before them. The floor is 100 ms for `first_get`, `first_find`, `ready` and
  `first_query` and 0.5 ms for warm operations. At least three reference runs are
  required.

`--ratio`, `--cold-floor-ms`, `--warm-floor-ms`, `--sustain` and `--window` change
the thresholds. A shift stays reported until it enters the reference window, and
only while the latest run measures that clock. Skipped runs are ignored by both
comparisons. Counters assume the frozen fixtures never change: a regenerated
fixture moves every counter and reads as a work change.

## Measure the serving process

`provenance.py --serve` builds the release `norn` binary with the `counters`
feature. Its receipt is separate from the in-process worker's receipt. Pass it
as `record.py --engine serve --serve-build <receipt>`, over fixtures generated
by a current-engine run. The default scales remain 2,000 and 10,000 background
documents. `baseline.py --serve-build <receipt>` also adds the serving process
to the current and legacy comparison.

The serving engine uses its own port below the ephemeral range and private
configuration and data directories. The quiet-host check includes resident
`norn serve` processes. Warm calls retain one HTTP connection. Each call reads
the counters route before and after its wire or MCP request. Instrumentation requests
stand outside the round-trip clock. Serving overhead is the round trip minus
`x-norn-host-time-us`, which includes readiness retries and admission and pool
waits. Raw evidence retains the report size and the request counters beside
each overhead reading. Deltas retain the final counters request's own bearer
check, the same explicit extra lookup the serving counter bars account for.
The authored p95 allowance is 6 ms plus 125 ns per
report byte. Release calibration at 2,000 and 10,000 background documents
measured a largest small-report p95 of 4.765 ms; the Get size pair added
30.2 and 100.7 ns per added byte at those scales. Records retain the residual
p95 and say whether it fits the allowance. An excess remains a measured result
in the timing record and job summary.

The same process and build also serve `/mcp`. The MCP client initializes once
per connection, then sends `MCP-Protocol-Version: 2025-11-25` on subsequent
requests. Each `tools/call` uses the wire workload's parameters with `mode`
removed; the `set`, `new` and `move` tools apply their writes. A write asks for
the `full` answer, which the wire route gives by default.

Routes run in alternating whole ABBA blocks: wire, MCP, MCP, wire, then MCP,
wire, wire, MCP. The combined-call discard is rounded up to a block boundary;
for writes it is the larger of warmups and write payoff. Each route's retained
sample count is rounded up to a multiple of four. Fresh create names and field
values follow the combined iteration number. Both routes see both rename
directions equally, without restoring state or repeating an absorbed write.

| Record metric | Meaning |
|---|---|
| `warm.mcp.<workload>.median`, `.p95` | MCP round trip, beside the existing wire metrics. |
| `overhead.mcp.<workload>.p95` | MCP round trip minus the host-time header, beside wire overhead. |
| `mcp_delta.<workload>.median` | Median MCP round trip minus median wire round trip, on the same process. |
| `mcp.tools_list.<revision>.bytes` | Encoded `tools/list` body length for each supported revision; reported without a ceiling. |

Raw overhead samples carry dispatch, statement and byte counters. The delta
record also retains median counters for each route and the median report size.
Report bytes count the inner wire answer once; encoded MCP bytes include its
structured and text representations. The delta allowance is 1 ms plus 10 ns
per report byte. A record preserves the observed delta and whether it fits.
The allowance is calibrated from the first hosted record, at 2,014 and 10,014
documents with three processes each: the largest small-report median delta was
0.034 ms, and Get large, at 51,481 report bytes, added 0.084 ms, about 1.6 ns
per byte. The fixed term is about 30 times the small-report reading and the
per-byte term about 6 times the large one. An earlier local release calibration
on a loaded host read up to 2.425 ms, which is why hosted records set the number.
The recorder deadline is 420 seconds plus 8 seconds per 1,000 background
documents per process, about 3.5 times what each process took on the first
hosted record (about 125 seconds at 2k and 142 at 10k, idle cycle included);
six processes total 47 minutes at the nightly scales, inside the job's
120-minute guard.
MCP overhead and deltas are timing evidence, separate from the PR counter bars.
The current and legacy engines retain their existing comparisons.

Each process starts with one configured registration and no derived directory.
The subject starts as the CLI launches a host, `norn serve --auto-launched`, with
its port in the private config's `[endpoint] port`, because the flag conflicts
with `--port`. The config also sets `auto_exit_after` to its 24 h maximum, so
the host's idle exit cannot end a run that waits for an idle detach.
First-use clocks cover launch to the listening log, launch to the first Get
answer (`first_answer_after_auto_launch`), a fresh TCP connection to its Get answer, and the first Get after an
observed idle detach. Each retains hello, token-lookup and connection-attempt
counts. Every connection the engine opens first runs a hello with a fresh random nonce and verifies the host's MAC, channel, host and client addresses before any bearer is sent, so a fresh connection includes that hello before its bearer request.
Launch to listening also records registration and derived-directory
counts. The engine waits for observed states under deadlines. Its fixed pools
spawn eagerly and never retire, so resource sampling needs no keep-alive wait.
RSS, peak RSS, descriptor and thread readings come from the process's `/proc`
entries. The nightly's serve report keeps these beside the stored legacy record's
readings when that record's key matches the run; otherwise it shows why and no
legacy values. The in-process engine's readings for the same commit and fixtures
are in the current job's report from the same run.

## Run the nightly engines

`nightly.py --output <new-directory>` builds the receipted subjects, generates
the fixtures with the current worker, and records the engines `--engines`
names: `current`, `serve` and `legacy`, all three by default, each serially.
Legacy 0.48.3 is frozen after its published archive digest is checked;
`--legacy <executable>` uses an already installed binary instead. Each engine's
`record.py` run has its own deadline, a runaway bound that grows with the
processes and the size of each fixture. `nightly.py` keeps receipts, fixture
manifests, records and worker logs in `evidence.tar.gz`, whatever the outcome,
and writes `summary.md`, which it also appends to the job summary in Actions.
`--sizes 300 --processes 1 --samples 2 --warmups 0 --write-payoff 0` provides
the smallest local measurement run.

Full regression runs current and serve in two jobs, one engine each. Legacy is
not recorded there: version 0.48.3 rescans the vault on every write, so a field
update takes about half a second at 2,000 documents and three at 10,000 on a
hosted runner, and one 10,000-document process takes up to two hours. Legacy is
recorded once and stored instead.

The summary opens with a provenance table: each record's executable, when and
where it was recorded, and its settings. When legacy is not among the engines
recorded, the summary then says one of three things about the stored legacy
record:

- **No legacy record is stored**, so legacy is not compared.
- **The stored legacy record does not match this run**, followed by every reason:
  a different legacy executable, a fixture whose bytes differ at a measured
  size, a size the stored record lacks, or a different record version. Its values
  are not shown. In Actions, the job also raises a warning.
- The stored legacy record matches this run. Its values stand in a
  `legacy (stored)` column beside the engines measured, for the sizes this run
  measured.

### Store the legacy record

The stored record is `scripts/performance/legacy-record.json`. It is a timing
record of the legacy engine, at the settings above: 2,000 and 10,000 background
documents, three fresh processes per size, five warmups and 400 measured calls,
with writes measured after their first 200 calls. It adds the key the nightly
checks (the legacy executable's digest, each fixture's tree digest and the
record version, beside which it compares the process count, samples, warmups and
write payoff the record carries, so a run at other settings is never compared), the run that recorded it, and when each part ran and under
what load.

A committed file is the durable form. A workflow artifact expires, and a
committed record changes only through a reviewed pull request, so the numbers a
nightly sets beside current main are ones a reviewer has seen, with their key
and provenance in the diff.

Record it again whenever a nightly reports that the stored record does not
match: after a generator change moves a fixture's bytes, after the record format
changes `RECORD_VERSION`, or to measure another legacy executable.

1. Dispatch the recording workflow on the branch that should carry the new record:

   ```sh
   gh workflow run legacy-record.yml --ref <branch>
   ```

   Each of its six `part` jobs records one legacy process of one size on a
   runner of its own, with `nightly.py --engines legacy --sizes <size>
   --processes 1`. The `assemble` job then summarizes the six parts as one record
   of three processes per size. It refuses a part that is incomplete, has
   another record version or other settings, or measured another executable,
   and parts of one size that measured different fixtures.

2. Download the assembled record, replace the stored one with it, and commit it through a
   pull request:

   ```sh
   rm -rf .scratch/legacy-record &&
     gh run download <run-id> --name legacy-record --dir .scratch/legacy-record &&
     cp .scratch/legacy-record/legacy-record.json scripts/performance/legacy-record.json
   ```

   `gh run download` does not overwrite an existing file, so the record is
   downloaded into an emptied scratch directory first, and the tracked record is
   replaced only if the download succeeded.

The parts' evidence archives, which keep each process's raw samples, stay
with the recording run as `legacy-part-<size>-<process>` artifacts until they
expire. The rows in the stored record are summarized from them, so they are not
needed to read it.

Each part is a fresh process on its own runner, as the record mode's processes
are fresh processes on one host. The median across them therefore also spans
runner hardware, and each part's load is kept with the record.
