# CI coverage and regression evidence

Ordinary functional tests remain required on pull requests, including doctests and
feature-enabled host cases. Stable counts and structure are correctness evidence.
Clocks and trends use scheduled and dispatched measurement lanes. A fast
runner can hide excessive work, and a slow runner can distort a timing.
See [release evidence](#release-verification-and-reuse) for the checks
that qualify a stable release.

## PR and full-regression coverage

`ci.yml` runs six jobs on PRs, main pushes and manual runs. Ordinary default
workspace tests and doctests split by package across three of them. `build and test`
runs everything except `norn-host`, `norn-testkit` and `norn-serve`.
`build and test (norn-host and norn-testkit)`, whose required name predates the
current package list, runs `-p norn-testkit -p norn-serve`. `host functional
(induced-failure)` runs `-p norn-host --features induced-failure`. The catch-all uses
`--workspace --exclude norn-host --exclude norn-testkit --exclude norn-serve`, so new
crates join it. The package lists must match exactly, and every package's ordinary tests
and doctests run on PRs in exactly one of the three jobs.
`norn-serve` runs in `build-host` beside `norn-testkit`, carrying `norn-workspace-hack`
and the aligned dev-dependencies so the shard stays on the whole-workspace test feature
set while `norn-testkit` itself stays lean for `norn-gate-steps` and the `architecture`
job.

`norn-host` runs once on PRs, with `induced-failure` on. Every case its
default-feature run executes also runs with the feature, and its `compile_fail`
doctests do not depend on the feature. The feature-off build stays proven on
every PR by compilation: the `build` job runs `cargo build --workspace` over
the shipped graph after its test shard (reusing feature-unchanged `.rlib`
artifacts from the test build while still compiling and linking the shipped
binary), and the workspace clippy compiles `norn-host`'s targets with the
feature off. The nightly `regression.yml` still runs the default-feature suite
for the whole workspace, `norn-host` included, so a break only the feature-off
run shows is caught within a day.

The two package shards, `build` and `build-host`, each build tests with the
whole-workspace feature set, guarded by `norn-testkit --test feature_unification`.
`norn-workspace-hack` (a dev-only leaf crate with an off-by-default `unify`
feature enabled only from `[dev-dependencies]`) unifies third-party target and
proc-macro features across `-p <crate>` test runs and CI shards without
affecting `cargo build --workspace` or shipped libraries, while aligned
dev-dependencies (`norn-config/test-support`, `norn-fs/{induced-failure,test-support}`,
and `norn-testkit/store-induced-failure`) align the internal dev features. The
host functional job runs `norn-host` with `induced-failure` enabled, plus the
focused `norn` drain-hold cases.

The four Linux build, lint and test PR jobs (`build`, `build-host`, `lint`, and
`host-functional`) build the bundled SQLite (`libsqlite3-sys`) at opt-level 3 by
passing `--config profile.dev.package.libsqlite3-sys.opt-level=3` to their
Cargo commands, set `CARGO_PROFILE_DEV_DEBUG` and `CARGO_PROFILE_TEST_DEBUG` to
`line-tables-only` at the job level, and invoke the local composite action
`.github/actions/setup-linux-linker` (which installs Ubuntu's `mold` package and
exports `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS` with
`-C link-arg=-fuse-ld=mold -C split-debuginfo=unpacked`, skipped by
`scripts/gate.sh` because it is a `uses:` step). They share the
`sqlite-opt3-mold-lt` `rust-cache` key so optimized SQLite and slim debug
artifacts stay cached across runs and a cold local `scripts/gate.sh` run keeps
all four jobs on one uniform workspace build instead of rebuilding across jobs
(in a default local gate run without caller debuginfo env vars,
`scripts/gate.sh`'s `norn-gate-steps` helper and the `architecture` job stay at
opt-level 0 with default debuginfo and therefore build `norn-testkit`'s full
dependency graph separately from the four `line-tables-only` jobs; setting
`CARGO_PROFILE_DEV_DEBUG=line-tables-only` and
`CARGO_PROFILE_TEST_DEBUG=line-tables-only` in the caller shell shares the
non-SQLite third-party crates between them).

Per-package profile overrides are passed as a `--config` flag, because Cargo
does not read `profile.<name>.package.<name>` settings from environment
variables. Confirm a build-configuration change in the verbose (`-v`) output
of the same cargo command the lane runs, so the test profile and test-only
dependencies are covered: tests pass whether or not the override applied. A job with a different build
configuration needs its own `rust-cache` key, because the action does not save
after an exact-key restore, so a shared key recompiles the changed objects on
every run.

The macOS PR job (`platform`) runs `folding_cost`, whose `build_subject` guard
refuses `CARGO_PROFILE_*` variables and optimization flags, so it keeps
opt-level 0 and instead sets `RUSTFLAGS: -C debuginfo=line-tables-only` (which
the guard allows, and `Swatinem/rust-cache@v2` hashes into its cache key). Every
nightly correctness and measurement lane in `regression.yml` and the
`architecture` job (which never opens SQLite) run without those flags so their
builds stay at opt-level 0 with default debuginfo. The nightly performance
script instead builds release subjects and verifies their optimized profiles in
its build receipts.

| PR job | Evidence |
|---|---|
| Build and test | Default tests and doctests except norn-host, norn-testkit and norn-serve, followed by shipped-graph `cargo build --workspace` (SQLite opt-level 3, line-tables-only, mold) |
| Build and test (norn-host and norn-testkit) | Default norn-testkit and norn-serve tests and doctests (SQLite opt-level 3, line-tables-only, mold) |
| Lint and document | Format, clippy across default/shipped/induced-failure/counters contexts, performance-harness, release-driver and dogfood-sampler unit tests, wire/MCP counter bars and counters-route unit tests, denied-warning rustdoc (SQLite opt-level 3, line-tables-only, mold) |
| Host functional (induced-failure) | The only PR run of norn-host's ordinary tests and doctests, feature-enabled, including churn and rolling-heal correctness and drain holds (SQLite opt-level 3, line-tables-only, mold) |
| macOS platform | Embedding determinism, filesystem contracts, release authentication (the norn-trust suite beside the bootstrap verifier), measuring launcher, early reads, provisional registration, Obsidian parity, exact case-rename and unreadable-document/subtree cases, BSD port probe, folding-root spelling bar (line-tables-only via `RUSTFLAGS`) |
| Architecture | Actionlint and the workspace architecture boundary gate |

`regression.yml` runs the complete nine-job matrix at 02:17 UTC daily and by
manual dispatch. Its `full ` job names retain the build (including `serve_counters`),
induced-failure, full macOS platform, folding-counter, architecture, Linux counter,
Linux memory (including `serve_memory`), and the two nightly performance jobs,
current and serve.
The complete lockdown and process-death recovery targets run in its Linux
induced-failure and macOS platform jobs. Counter and memory lanes run in full
regression; the focused PR macOS spelling bar also runs `folding_cost`.

The dormant pinned-candidate soak/certification campaign (`certify.yml`,
`soak.yml`), legacy coverage corpus, and regression JSON ratchet have been
retired; the workspace boundary architecture gate (`norn-testkit --test architecture`)
remains required on every PR and nightly run.

`serve-soak.yml` is the separate hour-long real-process soak, described under
[The serving soak](#the-serving-soak).

Fault, counter, and memory cases live in ignored lane targets adopted wholesale
through `lane-suite.sh` with the features each target needs. Exact macOS native
cases use `test-suite.sh` with `--exact --include-ignored`, so moving a fault
case cannot silently skip it.

Full jobs keep their profiles, features, authored assertions and runaway guards.
macOS uses `macos-15` and asserts ARM64. Host fault and counter lane steps name
`LANE_FEATURES: induced-failure`. The full Linux memory job keeps its 20-minute
guard and existing feature selections.

Two independent jobs measure performance, `full nightly performance (current)`
and `full nightly performance (serve)`. Each records one engine with
`nightly.py --engines <engine>` and uploads `nightly-performance-<engine>-<attempt>`.
The script builds independently receipted release subjects outside the
workspace target, so neither job needs build-job artifacts or waits on another
job. Each has its own checkout, Rust cache and `regression-<job>-<attempt>`
identity receipt. Each job's summary sets the stored legacy record beside its
engine or says why it cannot, as `docs/performance.md` describes. Complete
release evidence requires both jobs and both performance artifacts as well as
the other seven jobs. An artifact can contain partial diagnostics after an
engine fails; its presence alone does not qualify a run. A complete current
artifact contains `current/record.json` and `summary.md`, and a complete serve
artifact contains `serve/record.json` and `summary.md`.

Legacy Norn 0.48.3 is not recorded nightly. The dispatch-only `legacy-record.yml`
records it in six parallel `part` jobs, one process of one size each, and an
`assemble` job that uploads the record to commit as
`scripts/performance/legacy-record.json`. It is no part of release evidence.

Each performance guard is a runaway bound over completed hosted runs, and
`nightly.py` gives each engine's recorder a deadline inside it, so a stuck
engine still packages its evidence before the job is cancelled:

| Job | Guard | Completed runs | Recorder deadline |
|---|---:|---|---|
| `full nightly performance (current)` | 30 min | 6m47s and 4m43s; each process 25 to 41 s | 60 s + 10 s per 1,000 documents per process: 12 min |
| `full nightly performance (serve)` | 120 min | Two-route hosted record: about 125 s per process at 2k and 142 s at 10k, including the idle wait | 420 s + 8 s per 1,000 documents per process: 47 min |
| `legacy-record.yml` part, 2,000 documents | 90 min | 16m57s to 18m07s; the process 14m49s to 15m34s | 600 s + 1,600 s per 1,000 documents: 63 min |
| `legacy-record.yml` part, 10,000 documents | 300 min | 1h36m12s to 1h57m08s; the process 1h33m42s to 1h54m04s | 600 s + 1,600 s per 1,000 documents: 4 h 37 min |

Each job also builds its release subjects first, about 3 minutes for the
current worker and 1.5 more for the serving binary. Serve's 60 s idle wait is
part of what it measures, the first Get after an observed idle detach. It is
not shortened: the idle clock starts while a from-zero build can still be
running, so a shorter wait could detach the vault before the warm calls.

Every suite runs through the flake tripwire, which records ledger matches without
retrying or changing verdicts. Ignored targets use `lane-suite.sh`, whose shared
`test-suite.sh` rejects an empty successful run and preserves command failure.
Whole-workspace invocations may legitimately contain empty binaries and do not use
that single-target guard.

Full regression uses Cargo's `--no-fail-fast`. After identity succeeds, widening
`!cancelled()` conditions let later independent suites collect evidence while an
earlier failure stays red. An identity failure skips the build and test steps;
its failed receipt is still uploaded. Failed compilation or missing prerequisites can leave obligations
unexecuted; they supply no passing evidence.

## Candidate identity and manual runs

Each full job checks the actual Git `HEAD` against the captured event SHA, workflow
SHA and expected candidate. All four must be the same lowercase 40-character SHA.
The optional `candidate` input asserts identity; it never selects another checkout.
There is no checkout `ref` override. The workflow definition and tested tree come
from the same captured commit.

After this workflow exists on the default branch, dispatch a branch or tag that
holds the intended candidate:

```sh
gh workflow run regression.yml --ref <branch-or-tag> -f candidate=<full-candidate-sha>
```

An advancing branch or incorrect selector fails identity rather than qualifying a
different candidate. For a scheduled run, the expected candidate is the captured
main commit. Each job uploads `regression-<job>-<attempt>` containing an identity
receipt, including the actual SHA, workflow SHA, job, run ID, attempt and platform.
An identity receipt alone does not establish that tests passed.

One full run executes at a time. Running work is retained; GitHub can replace a
pending request. A cancelled candidate supplies no evidence and needs a deliberate
new dispatch. Coverage does not promise testing every intermediate main commit.
Scheduled runs can be delayed or dropped, so a cron declaration is not proof of a
completed daily run. See [GitHub workflow events](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#schedule).

## Release verification and reuse

A stable release needs a successful complete `regression.yml` run for its
exact candidate. A compatible scheduled result for the same SHA may supply
it. Otherwise dispatch the candidate. Verify the repository and workflow
identity from trusted run metadata. This workflow does not publish a release.

Inspect the recent runs and selected run:

```sh
gh run list --workflow regression.yml --limit 10 --json databaseId,headSha,createdAt,status,conclusion,url
gh run view <run-id> --json headSha,attempt,status,conclusion,jobs,url
gh run download <run-id> --pattern 'regression-*-<attempt>' --dir <evidence-directory>
```

Verify all of the following before accepting release evidence:

- The same run attempt completed successfully with all nine expected full jobs.
  Their names are the complete matrix names prefixed with `full `.
- Every required job and step executed its obligations successfully. Missing,
  skipped or cancelled required evidence does not qualify. A filter that
  runs zero required tests supplies no evidence.
- All nine receipts identify their expected job and the same run ID and attempt.
  Each has `identity_matches: true` and candidate, event, workflow and checkout
  SHAs equal to the intended candidate.
- The suite contract is `active-regression-v1`; the candidate's checked-in commands,
  profiles, features and platforms satisfy the required verification contract.
  Retain the receipts and job results together. Missing or expired evidence needs
  a new qualifying run.
- Known release-blocking failures affecting the candidate have an explicit
  disposition. An unrelated older green commit does not clear them.

The full matrix includes all build, lint, documentation and architecture
checks and both complete performance records. PR merge results cannot qualify
an exact candidate. A stable release also needs a qualifying hour of the
[serving soak](#the-serving-soak) for that commit. The two runs can proceed
concurrently. Reuse each independently while the evidence remains available
and applicable. Repeat a missing or incomplete check in full.

The instrumented host tests the source. Verify the [final packages](release.md#packages)
separately.

### Release packages

`package.yml` builds and checks the four release archives, one job per target, each on
its own hosted runner: `macos-15` (Apple Silicon), `macos-15-intel`, `ubuntu-24.04` and
`ubuntu-24.04-arm`. Each job first asserts that the runner's hardware is the target's
CPU, then builds the fixture harness and runs
`scripts/release/build.py package` for its target. It uploads
`package-<target>` holding the archive, `receipt.json` and `package-receipt.json`. The
[package check](release.md#the-package-check) runs inside that command, so a job that
passes has executed every exercise and negative check on its platform. A cross build is
never used.

It runs on pull requests that change the packaging path (the release scripts, this
workflow, `norn-trust`, the install, update, release, help, version and service sources
of `norn-client`, `norn`'s build script and manifest, `Cargo.lock` and the toolchain pin),
and by hand:

```sh
gh workflow run package.yml --ref <branch> -f version=0.49.0
```

A pull request packages the rehearsal version `0.49.0`. The jobs hold `contents: read`
only: no release, tag or package write, no signing secret and no persisted checkout
credentials. Both are held by `scripts/release/test_build.py`. The jobs use no build cache,
because the driver refuses `CARGO_INCREMENTAL`, which the cache action sets. The Linux jobs
install `musl-tools` and allow unprivileged user namespaces, which the check uses to
isolate the live default port. The macOS jobs, which have no network namespace, pass
`--disposable-host` from the matrix, so the check runs on the disposable runner's own
network; the Linux jobs do not pass it.

A package job is not a required check and is not part of `scripts/gate.sh`. Until the
production roots are provisioned, every package records `"qualified": false` with the
missing production root; a green job is packaging and native installation evidence, not
qualification.

Keep the test inventory with its workflow callers and result checks. A suite
must check the candidate identity against its versioned reference. Report
version skew when the installed binary is ahead of that reference. Neither
skew nor a binary that differs from the candidate qualifies a release.

## The serving soak

`serve-soak.yml` runs the ignored `serve_soak` target for 3,600 seconds: one real
`norn serve` built with `counters,induced-failure` works the ≥5k `soak` profile
under file churn and MCP reads, with one `stream=fails` watcher dose that it must
recover from. The instrumented host is evidence about the source, never about a
distributed executable, and it is Linux and glibc only. The 90-minute job guard
is a runaway bound over compilation, attachment and the hour of load. Local runs
can shorten the load with `NORN_SOAK_DURATION_SECS`; such a run never qualifies.

It starts two ways:

- **Scheduled canary.** At 03:43 UTC daily, the `select canary commit` job takes
  the commit the schedule captured from main and asks the API for this
  workflow's completed runs of it. When the latest attempt of one of them holds
  a completed `serve soak` job whose `MCP real process soak` step passed or
  failed, the canary skips that commit. A skipped run supplies no evidence.
  Compilation and attachment happen inside that step, so their failures also
  count as failed attempts. Diagnose a failure and dispatch the commit again
  when ready. A failure before the step, a missed schedule, a cancelled or
  timed-out soak, or a skipped step leaves the commit due at the next check
  if main has not moved. Runs
  of the workflow from before this contract named their job `serve-soak` and do
  not count. Neither result gates a pull request or a nightly.
- **Manual dispatch.** A dispatch always soaks, and its required `candidate`
  input asserts the exact commit as in full regression; it never selects a
  different checkout. A mismatched candidate fails the `select` job, so it never
  counts as a tested commit:

  ```sh
  gh workflow run serve-soak.yml --ref <branch-or-tag> -f candidate=<full-candidate-sha>
  ```

One scheduled check runs at a time and GitHub may replace a pending one; each
dispatched candidate has a concurrency group of its own, so a canary never
replaces a release request.

`.github/scripts/serve-soak.py` holds the contract. Both jobs refuse a checkout,
event, workflow and candidate that disagree on the full SHA. After the soak
step the job attempts to record evidence even on failure. A cancellation or
timeout can prevent recording or uploading it.

`evidence.json` carries the schema version, suite contract `serve-soak-v1`,
identity receipt, job, run ID, attempt, event, repository ID, workflow ref and
path, declared features, OS, architecture and step outcome. The test prints a
`soak_evidence` line before judging the final limits. It includes configured and
actual load seconds, ticks, warm reads and successful warm calls, recoveries and
dose hits, null readings, peak and high water above the null, four quarter means,
slope and whether it was judged, initial, peak and final descriptors, descriptor
growth, final-write settle time and the corresponding limits. An earlier abort
can leave the measurements null. The job uploads `serve-soak-<attempt>` with the evidence, the
identity receipt and the full log for 90 days. Its last step verifies the
evidence, so a run that does not qualify fails even when the test step passed.

To use a soak as release evidence, find the run for the candidate and confirm
that its latest attempt concluded success with a successful `serve soak` job,
then download that attempt's artifact and verify it:

```sh
gh run list --workflow serve-soak.yml --json databaseId,headSha,event,attempt,status,conclusion,url
gh run view <run-id> --json headSha,attempt,jobs,conclusion,url
gh run download <run-id> --name serve-soak-<attempt> --dir <evidence-directory>
python3 .github/scripts/serve-soak.py verify <evidence-directory>/evidence.json \
  --candidate <full-candidate-sha> --run-id <run-id> --attempt <attempt> \
  --repository-id <repository-id>
```

Verification refuses evidence for another commit, run, attempt or repository, a
job or workflow other than this one, a step outcome other than success, a
configured or actual load under 3,600 seconds, an unjudged slope, a dose that did
not fire exactly once or produced no recovery, a missing measurement, and any
reading above the limit recorded beside it. A run whose soak job was skipped has
no artifact and supplies nothing. Expired evidence needs a new dispatch.

## Failure response and adoption

Ordinary full-regression failures block releases and require a tracked, owned fix.
Unrelated feature merges may continue after their own required checks pass.
Confirmed corruption, loss of authored bytes or violated write/refusal safety can
stop merges; triage records that classification and what clears it. Diagnose red
runs before rerunning. A runner failure or missed nightly supplies no positive
regression evidence. A failed serving soak is triaged the same way: it blocks a
stable release of its commit and gates no nightly. Repairs may dispatch a full run immediately.

The `main` ruleset requires these checks:

- `build and test`
- `build and test (norn-host and norn-testkit)`
- `lint and document`
- `host functional (induced-failure)`
- `determinism and filesystem (macOS ARM64)`
- `architecture gate`
- `CodeRabbit`

Full-run names stay distinct so a manual regression run cannot alias a
PR-required context.

## Review bots

`CodeRabbit` is a required context, but its review is best-effort. A completed
`CodeRabbit` check run that concludes success, neutral or skipped satisfies the
ruleset; a rate-limited review usually posts neutral. A rate-limited CodeRabbit can post no check run at all, and
the ruleset then refuses the merge. Before calling a PR ready, confirm that the
head's `statusCheckRollup` holds a `CodeRabbit` entry. If the entry is missing,
ask once with `@coderabbitai review`, or `@coderabbitai full review` when the
head was already reviewed, and do not hold a PR whose own checks and review
passed for a full review slot.

Kody is not a required context. It skips a PR whose base is not `main` or whose
check ran while the PR was a draft; `@kody start-review` asks again. Read and
answer every finding from both bots before merging, including CodeRabbit's
comments outside the diff.

## Local runs

The Linux build jobs in PR and full regression CI install Bash, Zsh, Fish
and groff. They require the `serve_wire` tests to check shell syntax, completion
suggestions and rendered manual output. Local runs skip only checks whose
external programs are missing. To require all of them locally, run

```sh
NORN_REQUIRE_GENERATED_TOOLS=1 cargo test --locked -p norn --test serve_wire generated_cli
```

To run the package check locally, build and check the archive for the machine's own
target, as [release packages](release.md#packages) shows. On Linux the musl build needs
`musl-gcc` on `PATH`, the `rustup` target for `*-linux-musl`, and unprivileged user
namespaces. The check refuses a target that is not the machine's own, so the macOS and
ARM64 archives are checked only on those machines.

`scripts/gate.sh` runs what a pull request's Linux CI runs. It executes each
`run:` step of every job in `.github/workflows/ci.yml` whose `runs-on` is
`ubuntu-*`, in file order, with the environment the workflow layers over each
step. It skips `uses:` steps (checkout, the cache, the actionlint container) and
every job on another runner, so the macOS job is not run. The commands come
from the workflow when the script runs, through the `norn-gate-steps` binary of
`norn-testkit`, which reads the workflow with a reader that shares the CI
guards' env layering. A step added to `ci.yml` therefore joins the gate with no
edit to the script. Each step runs under `bash -e`, as CI runs a step that
names no shell. What the script cannot honor as CI does stops it with an error:

- a step with an `if:`, `continue-on-error`, a `working-directory`, a `shell`,
  a `${{ }}` expression in its command or environment, or a `run` that is not
  a string;
- a step whose command names a runner file: `GITHUB_ENV`, `GITHUB_PATH`,
  `GITHUB_OUTPUT`, `GITHUB_STATE` or `GITHUB_STEP_SUMMARY`. The runner reads
  those files back for later steps and nothing does locally. A script the
  command calls is not read, so one that writes a runner file is not caught;
- a job with an `if:`, `continue-on-error`, `container`, `services`, `needs`,
  `strategy` or `defaults.run`, or a `runs-on` that is missing or is not a plain
  string;
- a workflow with `defaults.run`, and an `env` at any level that cannot be read
  whole;
- a job whose `timeout-minutes` is not a positive number, and a step with a
  `timeout-minutes` of its own.

A job's `timeout-minutes` is its guard locally as in CI, where it cancels a hung
job; a job that sets none gets GitHub's 360 minutes. The job's steps share the
guard, and its clock starts with the first of them the run selects. A step
still running when the guard is reached is stopped, with `TERM` and then with
`KILL`: every process in its process group, and in the group of each process
descended from it, which is where a test's own child processes are. That step
and the job's later steps are reported as `GUARD`, which counts as failed, and
the gate goes on to the next job. A guard is a runaway bound: `GUARD` says the
job reached it, not that a step was slow. Two kinds of process are not
stopped: one that left the step's group and whose parents had all ended by
then, and one started in a group of its own in the moment between the stop's
listing of the step's processes and its `TERM`.

Each step prints its job and name, then PASS or FAIL with its exit status and
wall time. The gate keeps going after a failure, ends with a summary of every
step, and exits non-zero if any step failed. A step has no input and runs in a
process group of its own. A signal that stops the gate (`INT`, `TERM` or
`HUP`) stops the running step the same way first, and a gate that is killed
outright takes its step with it about a second later, or about three for a
step that does not end on `TERM`. `--list` prints the steps and
their environment without running them, `--job <key>` runs one job, and
`--step <number|name>` runs one step (a name that stands in more than one job
needs `--job`), so an edit to the script or the workflow
can be checked without a full run.

The script holds no machine policy: it writes no absolute path and takes no
lock. The caller supplies `CARGO_TARGET_DIR`, `TMPDIR`, `CARGO_BUILD_JOBS`, the
toolchain on `PATH` and any lock that serializes heavy cargo runs, for example
`flock <lockfile> scripts/gate.sh`. No step of the Linux gate runs the
build-profile guard: only the ignored lanes of `regression.yml` and the macOS
job reach it. The four Linux PR jobs in `ci.yml` already set
`CARGO_PROFILE_DEV_DEBUG` and `CARGO_PROFILE_TEST_DEBUG` to `line-tables-only`
(which `scripts/gate.sh` inherits); a caller may also export both variables in
their shell so `norn-gate-steps` and the `architecture` job share third-party
dependencies with them. The guard itself refuses any
`CARGO_PROFILE_*` variable, an optimization flag in `RUSTFLAGS` or
`CARGO_ENCODED_RUSTFLAGS`, a profile table in a cargo config or the workspace
`Cargo.toml`, and a relative or unresolved `CARGO_HOME`; keep those out of any
shell that runs the ignored lanes.

The gate does not run the nightly lanes: `counter_gate`, `serve_counters`,
`serve_memory`, and the `lockdown` and `kill_recovery` fault lanes run in
`regression.yml` only. A green gate is therefore the PR's Linux checks, not the
full regression. When a change touches store-open or watcher semantics, or a
statement or path a counter or memory bar measures, run the deep lanes on the
candidate:

```sh
gh workflow run regression.yml --ref <branch> -f candidate=<full sha>
```

A full local test run still produces several gigabytes of debug test
executables (~34 integration binaries plus library unit-test binaries). Check
free space before starting, delete a checkout's `target/` once its PR is pushed
and verified, and shrink ad-hoc non-measurement runs with `CARGO_INCREMENTAL=0`,
`CARGO_PROFILE_DEV_DEBUG=line-tables-only`, and
`CARGO_PROFILE_TEST_DEBUG=line-tables-only`. A measurement suite refuses any
profile override, so measurement runs omit those variables.

An ad-hoc run that executes no measurement suite can also pass
`--config profile.dev.package.libsqlite3-sys.opt-level=3` to `cargo test` for
faster functional tests. The build-profile guard cannot see a `--config` flag,
so never pass it to a measurement suite.

The default macOS volume (APFS) folds case, so a walk or normalizer test with a
wrong case-sensitive branch passes on a Mac and fails only on the hosted Linux
lane. Before opening a PR that touches `norn-fs` path normalization,
shadow-name reading, exclusions or walk descent, run the `norn-fs` suite once on
a case-sensitive volume:

```sh
hdiutil create -size 512m -fs "Case-sensitive APFS" -volname nvcs /tmp/nvcs.dmg
hdiutil attach /tmp/nvcs.dmg
TMPDIR=/Volumes/nvcs cargo test -p norn-fs
hdiutil detach /Volumes/nvcs
rm /tmp/nvcs.dmg
```

The suites that build their sandbox under `CARGO_TARGET_TMPDIR` (`lockdown`,
`watch_lockdown`, `walk_memory` and part of `unreadable`) and the
`watch::observation_tests` unit tests, which build under `target/guard-scratch`,
stay on the checkout's volume. The reverse case is already provisioned: `norn-testkit`'s `volume` module mounts
a case-insensitive HFS+ RAM disk for cases stated only over a folding volume.

On macOS the temporary directory is reached through a link (`/var` links to
`/private/var`), so a test that records a root as spelled under `TMPDIR` fails
where production records the canonical spelling. To reproduce such a failure
on Linux, set `TMPDIR` to a symbolic link to a real directory. A production
test that fails only under this simulation and passes on hosted macOS is an
artifact of the simulation.
