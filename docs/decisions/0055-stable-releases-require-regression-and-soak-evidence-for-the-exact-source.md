---
status: accepted
date: 2026-12-17
---

# 0055 — Stable releases require regression and soak evidence for the exact source

## Context

A passing pull request tests a merge candidate under a bounded set of checks. It cannot establish how a long-running host behaves under sustained traffic, file changes and a watcher failure. A fast runner can hide growing work. A slow or unavailable runner can also distort a clock or supply no evidence at all.

The old certification campaign has been retired. Full regression records checkout identity per job. A separate Linux test exercises a real serving process under sustained load and induced failure. That test needs instrumentation the distributed executable must exclude.

## Decision

This decision supersedes [ADR 0004](0004-two-tier-measurement-and-authored-baselines.md) and retains its division by evidence kind. Deterministic work counts and structural assertions may gate pull requests. Elapsed-time trends and the hour-long soak stay outside pull-request acceptance. Job timeouts bound runaway work.

A stable publication needs three kinds of evidence for one immutable candidate.

1. One complete successful full regression attempt for its exact commit. Every required job and step ran under the required build settings. Verify the repository from trusted workflow run metadata. All nine job receipts must identify the expected jobs, agree on run ID and attempt, and match candidate, event, workflow and checkout commits. Both performance records are complete.
2. One qualifying hour of real serving under file churn and MCP reads on that commit. The run proves the prescribed watcher failure occurred, recovery completed, final writes became visible, and memory, descriptor and settling limits held. The instrumented process is evidence about the source.
3. Installation and behavior checks on each final archive. These identify the actual distribution bytes by digest, version, platform and compiled channel. Publication promotes those checked bytes unchanged.

A compatible completed run of either source check can be reused independently if its evidence remains available and its contract still applies. Missing, shortened, cancelled or mixed-attempt evidence cannot qualify. Re-run the affected workflow in full when necessary. A publication decision rechecks evidence, including dispositions of release-blocking failures, immediately before signing and publication.

Nightly prereleases are for testing. A changed main commit gets an independent soak as an early warning. Full regression continues on its own schedule. Neither result gates a nightly. A nightly still requires all supported packages, their verification and a signed manifest under the nightly identity. No nightly qualifies a stable release merely by being published.

## Consequences

Regression and soak may run concurrently. A stable release can wait for runner capacity or a fresh hour of evidence. This buys a direct recovery and sustained-resource check. A short smoke test cannot measure the trend after warm-up. A nightly failure is investigated under the normal failure policy, including the existing stop for confirmed write-safety or corruption failures.

A test suite carries its versioned reference. An installed binary ahead of that reference reports version skew, which cannot qualify a release. A binary that differs from the candidate fails the identity check. The test inventory moves with its workflow callers and result checks. A missing suite or a filter that runs zero required tests fails qualification. Keep one active set of checks, avoiding a second inventory of every test name or a copy of workflow text.
