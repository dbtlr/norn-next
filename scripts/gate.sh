#!/usr/bin/env bash
#
# Run what PR CI runs on Linux, locally, and say which step failed.
#
# The gate is every `run:` step of every Linux job (`runs-on: ubuntu-*`) of
# .github/workflows/ci.yml, in file order, each with the environment the
# workflow layers over it (workflow `env`, then job `env`, then step `env`).
# `uses:` steps (checkout, the cache, the actionlint container) are skipped, and
# so is every job on another runner, the macOS job among them. No command is
# written in this script: the `norn-gate-steps` binary of norn-testkit reads the
# workflow with a reader that shares the CI guards' env layering, so a step
# added to or removed from ci.yml changes what runs here with no edit to this
# file. A Linux step the gate cannot honor as CI does (an `if:`, a
# `working-directory`, a named `shell`, a `${{ }}` expression, a command naming
# a runner file such as `GITHUB_ENV`, a job `container`, `needs` or `strategy`)
# stops the gate with an error rather than running differently.
#
# A job's `timeout-minutes` is its guard here as in CI, where it cancels a hung
# job (GitHub's 360 minutes where a job sets none). The job's steps share it:
# the clock starts with the first of them this run selects. A step still
# running when the guard is reached is stopped, first with TERM and then with
# KILL: every process in its process group, and in the group of each process
# descended from it, which is where a test's own child processes are. That step
# and the job's later ones are reported as GUARD, which counts as failed, and
# the gate goes on to the next job. A guard is a runaway bound: GUARD says the
# job reached it, not that a step was slow. Two kinds of process are not
# stopped: one that left the step's group and whose parents had all ended by
# then, and one started in a group of its own in the moment between the
# stop's listing of the step's processes and its TERM.
#
# It runs the Linux counter bars (counter_gate), which are a job of ci.yml. It
# does not run the lanes regression.yml alone owns: the folding-root counter
# bars, the distinct-root spelling control, the serving counters, the memory
# bars and the fault lanes. See docs/ci.md, "Local runs".
#
# usage: scripts/gate.sh [--list] [--job <job-key>] [--step <number|name>]
#                        [--workflow <file>]
#
#   --list      print the steps that would run, without running any
#   --job       run only the steps of one job, by its key under `jobs`
#   --step      run only one step: its number in the --list output, or its
#               exact name (with --job, the number counts within that job); a
#               name that stands in more than one job needs --job
#   --workflow  read another workflow file, as a path from the repository root
#
# Every step runs to completion even after an earlier one fails. Each prints its
# job and name, then PASS or FAIL with its exit status and wall time, and the
# gate ends with a summary of every step and exits non-zero if any failed. A
# step runs in its own `bash -e`, which is how CI runs a step that names no
# shell, with only its own workflow environment added to the caller's, so
# nothing leaks from one step to the next. A step that names a shell is refused
# by the reader, because CI runs it under other options. A step has no input
# and runs in a process group of its own, which is what lets the guard stop it
# whole; a signal that stops the gate (INT, TERM or HUP) stops the running step
# the same way first, and a gate that is killed outright takes its step with it
# about a second later, or about three for a step that does not end on TERM.
#
# Machine policy belongs to the caller, not to this script. It writes no
# absolute path and takes no lock. The caller supplies CARGO_TARGET_DIR, TMPDIR,
# CARGO_BUILD_JOBS, the toolchain on PATH, and any lock that serializes heavy
# cargo runs, by wrapping the whole script, for example
#   flock <lockfile> scripts/gate.sh
# The helper that reads the workflow is built with cargo under that same
# environment.
#
# What a caller should know. No step of the Linux PR gate runs the build-profile
# guard (crates/norn-testkit/src/build_subject/). The lanes that call it are the
# folding_cost lanes (the folding-root spelling bar of the macOS jobs and the
# distinct-root spelling control of regression.yml) and the memory lanes of
# norn-fixtures, norn-host and norn; the counter bars this gate runs do not
# call it. The four Linux build, lint and test jobs
# in ci.yml already set CARGO_PROFILE_DEV_DEBUG and CARGO_PROFILE_TEST_DEBUG to
# line-tables-only (which this script inherits). The guard itself refuses any
# CARGO_PROFILE_* variable, an optimization flag in RUSTFLAGS or
# CARGO_ENCODED_RUSTFLAGS, a profile table in a cargo config or the workspace
# Cargo.toml, and a relative or unresolved CARGO_HOME; keep those out of a
# shell that runs the lanes that call it.
# CARGO_INCREMENTAL=0 is safe and shrinks the target directory.

set -uo pipefail

workflow=.github/workflows/ci.yml
list_only=0
only_job=
only_step=

usage() {
  sed -n '/^# usage:/,/^#   --workflow/p' "$0" | sed 's/^# \{0,1\}//' >&2
}

while [ "$#" -gt 0 ]; do
  case $1 in
    --list) list_only=1 ;;
    --job | --step | --workflow)
      # A missing value would select every step, and a mistyped command would
      # start the whole gate.
      if [ -z "${2-}" ]; then
        echo "gate: $1 needs a value" >&2
        usage
        exit 2
      fi
      case $1 in
        --job) only_job=$2 ;;
        --step) only_step=$2 ;;
        --workflow) workflow=$2 ;;
      esac
      shift
      ;;
    -h | --help) usage; exit 0 ;;
    *) echo "gate: unknown argument: $1" >&2; usage; exit 2 ;;
  esac
  shift
done

if ((BASH_VERSINFO[0] < 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] < 4))); then
  echo "gate: bash 4.4 or newer is required (mapfile -d)" >&2
  exit 2
fi

cd "$(dirname "${BASH_SOURCE[0]}")/.." || exit 2

# The workflow's steps, as NUL-delimited records (see norn-gate-steps).
scratch=$(mktemp -d) || exit 2
trap 'rm -r "$scratch"' EXIT
records=$scratch/records
if ! cargo run --locked --quiet -p norn-testkit --bin norn-gate-steps -- "$workflow" >"$records"; then
  echo "gate: could not read the steps of $workflow" >&2
  exit 2
fi
mapfile -d '' -t fields <"$records"

# Index every step: job key, job name, the job's guard in seconds, step name,
# and where its record starts.
jobs=()
job_names=()
guards=()
names=()
starts=()
at=0
while [ "$at" -lt "${#fields[@]}" ]; do
  env_count=${fields[at + 4]}
  jobs+=("${fields[at]}")
  job_names+=("${fields[at + 1]}")
  guards+=("${fields[at + 2]}")
  names+=("${fields[at + 3]}")
  starts+=("$at")
  at=$((at + 6 + env_count))
done

# The steps this invocation selects. Each keeps the number --step selects it
# by, so a list narrowed to one step still prints that step's own number.
selected=()
numbers=()
within_job=0
for i in "${!starts[@]}"; do
  [ -z "$only_job" ] || [ "${jobs[i]}" = "$only_job" ] || continue
  within_job=$((within_job + 1))
  if [ -n "$only_step" ]; then
    case $only_step in
      *[!0-9]*) [ "${names[i]}" = "$only_step" ] || continue ;;
      *) [ "$within_job" -eq "$only_step" ] || continue ;;
    esac
  fi
  selected+=("$i")
  numbers+=("$within_job")
done

if [ "${#selected[@]}" -eq 0 ]; then
  echo "gate: no step matches --job '${only_job}' --step '${only_step}'" >&2
  exit 2
fi

# --step promises one step. A number selects one; a name can stand in more than
# one job, as `Test` does in ci.yml, and is refused rather than run several times.
if [ -n "$only_step" ] && [ "${#selected[@]}" -gt 1 ]; then
  echo "gate: --step '${only_step}' names ${#selected[@]} steps; add --job, or use a number from --list" >&2
  exit 2
fi

# Print the command of step $1, indented.
show_command() {
  local start=${starts[$1]}
  local command=${fields[start + 5 + ${fields[start + 4]}]}
  printf '%s\n' "${command%$'\n'}" | sed 's/^/    /'
}

if [ "$list_only" -eq 1 ]; then
  for at in "${!selected[@]}"; do
    i=${selected[at]}
    printf '%d. %s (%s) / %s\n' "${numbers[at]}" "${jobs[i]}" "${job_names[i]}" "${names[i]}"
    start=${starts[i]}
    for ((e = 0; e < fields[start + 4]; e++)); do
      printf '    env %s\n' "${fields[start + 5 + e]}"
    done
    show_command "$i"
  done
  exit 0
fi

# How long the processes of a stopped step get to end on TERM, in seconds.
grace=2

# The gate's own process group, which stop_step never signals.
own_group=$(ps -o pgid= -p "$$" | tr -d ' ')

# The process groups a step holds, one to a line: its own, which its leader $1
# names, and the group of every process descended from that leader. A test's
# child processes lead groups of their own (norn-testkit's `process::Run`), so
# the step's group alone does not hold them. A process whose parents have all
# ended is no longer a descendant, and is not found.
groups_of() {
  ps -A -o pid= -o ppid= -o pgid= | awk -v step="$1" -v own="$own_group" '
    { parent[$1] = $2; group[$1] = $3 }
    END {
      under[step] = 1
      seen[step] = 1
      seen[own] = 1
      print step
      do {
        grew = 0
        for (pid in parent) {
          if (!(pid in under) && (parent[pid] in under)) {
            under[pid] = 1
            grew = 1
          }
        }
      } while (grew)
      for (pid in under) {
        if ((pid in group) && !(group[pid] in seen)) {
          seen[group[pid]] = 1
          print group[pid]
        }
      }
    }'
}

# Send signal $1 to every process group named after it. It fails where no
# group took the signal, which is when all of them are empty.
signal_groups() {
  local signal=$1 group reached=1
  shift
  for group in "$@"; do
    kill "-$signal" -- "-$group" 2>/dev/null && reached=0
  done
  return "$reached"
}

# Stop the step that $1 leads: every process in its groups gets TERM, then
# KILL for what outlives the grace. It returns once the groups are empty, or a
# grace after the KILL.
stop_step() {
  local groups signal polls
  mapfile -t groups < <(groups_of "$1")
  for signal in TERM KILL; do
    signal_groups "$signal" "${groups[@]}" || return 0
    for ((polls = 0; polls < grace * 5; polls++)); do
      signal_groups 0 "${groups[@]}" || return 0
      sleep 0.2
    done
  done
}

# The watchdog leaves this file when it stops a step at the guard.
guard_reached=$scratch/guard-reached

# A step runs outside this shell's process group, so a signal that ends the
# gate would leave it running. Stop it, and the watchdog beside it, first. A
# stop runs to its end: a second signal is ignored, and a watchdog already
# stopping the step at its guard is waited for, because only the first listing
# of a step's descendants finds them all.
stopped_by() {
  local leader
  trap '' HUP INT TERM
  if [ -e "$guard_reached" ]; then
    wait "$watchdog" 2>/dev/null
  else
    for leader in $(jobs -p); do
      stop_step "$leader"
    done
  fi
  echo "gate: stopped by SIG$1" >&2
  exit "$((128 + $2))"
}
trap 'stopped_by HUP 1' HUP
trap 'stopped_by INT 2' INT
trap 'stopped_by TERM 15' TERM

# A guard of $1 seconds, said in the workflow's unit where it is whole minutes.
guard_text() {
  if (($1 % 60 == 0)); then
    printf '%d-minute' "$(($1 / 60))"
  else
    printf '%d-second' "$1"
  fi
}

results=()
failed=0
gate_started=$SECONDS
number=0
job=
for i in "${selected[@]}"; do
  number=$((number + 1))
  start=${starts[i]}
  env_count=${fields[start + 4]}
  assignments=("${fields[@]:start + 5:env_count}")
  command=${fields[start + 5 + env_count]}
  label="${jobs[i]} / ${names[i]}"
  guard=$(guard_text "${guards[i]}")

  # A job's steps share its guard, from the first one this run selects.
  # SECONDS counts whole seconds, so one more keeps the stop from coming early.
  if [ "${jobs[i]}" != "$job" ]; then
    job=${jobs[i]}
    deadline=$((SECONDS + guards[i] + 1))
  fi

  printf '\n===== [%d/%d] %s =====\n' "$number" "${#selected[@]}" "$label"
  if [ "$SECONDS" -ge "$deadline" ]; then
    failed=$((failed + 1))
    printf '===== GUARD %s (not run: the job reached its %s guard) =====\n' "$label" "$guard"
    results+=("GUARD not run  $label")
    continue
  fi
  show_command "$i"
  began=$SECONDS
  # Job control makes each background command the leader of a process group of
  # its own, which is what stop_step signals. It is on for the two launches
  # only, so nothing this shell runs in the foreground takes the terminal.
  set -m
  # `env` keeps the step's variables out of this shell and of every later
  # step. A step outside the terminal's foreground group would be suspended
  # for reading the terminal, or for writing it under `stty tostop`; with the
  # two signals ignored the read fails instead, as it does in CI, and the
  # write goes through.
  (
    trap '' TTIN TTOU
    exec env "${assignments[@]}" bash --noprofile --norc -e -c "$command"
  ) </dev/null &
  step=$!
  # The watchdog stops the step at the guard. It also starts to stop it within
  # a second of this shell ending without its traps (a KILL), so neither one outlives
  # the gate holding what the caller handed down, a lock among them. `$$` is
  # this shell's pid inside the subshell too. The watchdog holds none of the
  # gate's output, so nothing reading that output waits on it.
  (
    while [ "$SECONDS" -lt "$deadline" ] && kill -0 "$$" 2>/dev/null; do
      sleep 1
    done
    ! kill -0 "$$" 2>/dev/null || : >"$guard_reached"
    stop_step "$step"
  ) </dev/null >/dev/null 2>&1 &
  watchdog=$!
  set +m
  # Discarding this shell's own errors keeps its note that the step, or the
  # watchdog, ended on a signal out of the report.
  wait "$step" 2>/dev/null
  status=$?
  # A watchdog that reached the guard is left to finish: it alone listed the
  # step's descendants while their parents still ran.
  [ -e "$guard_reached" ] || kill -KILL -- "-$watchdog" 2>/dev/null
  wait "$watchdog" 2>/dev/null
  if [ -e "$guard_reached" ]; then
    # A watchdog that reached the guard just as it was dismissed did not
    # finish, so what is left in the step's own group is stopped here.
    stop_step "$step"
    rm "$guard_reached"
    # Every later step of this job finds the guard already reached.
    deadline=$SECONDS
    failed=$((failed + 1))
    took=$((SECONDS - began))
    printf '===== GUARD %s (stopped at the job'\''s %s guard, %ds) =====\n' "$label" "$guard" "$took"
    results+=("GUARD stopped ${took}s  $label")
    continue
  fi
  took=$((SECONDS - began))
  if [ "$status" -eq 0 ]; then
    verdict=PASS
  else
    verdict=FAIL
    failed=$((failed + 1))
  fi
  printf '===== %s %s (exit %d, %ds) =====\n' "$verdict" "$label" "$status" "$took"
  results+=("$verdict exit=$status ${took}s  $label")
done

printf '\n===== summary: %d step(s), %d failed, %ds =====\n' \
  "${#selected[@]}" "$failed" "$((SECONDS - gate_started))"
printf '%s\n' "${results[@]}"

[ "$failed" -eq 0 ]
