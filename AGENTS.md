# norn

## Architecture

`docs/architecture.md` describes the running system and is the authoritative form of the invariant spine and the crate map — the contract reviews enforce against, including the dependency allowlist and the boundary invariants. Load it before proposing structural changes, adding a crate, or adding a dependency edge.

## ADRs and Glossary

We use the `documentation` skill for recording important decisions as well as glossary items. These can be found in the `docs/glossary.md` file and the `docs/decisions/` directory. An index of all decisions is maintained in `docs/decisions/README.md`, load this to get a high-level overview. These are load-bearing and should not be violated without a discussion with the user.

## Durable records

- Task annotations own task-specific implementation choices, completion evidence,
  measurements, limitations, and follow-ups. Session logs own the broader work
  narrative. Mechanism-specific contracts live beside their code, tests, or
  workflows; `docs/architecture.md` owns the current cross-cutting system contract.
- Create an ADR only when a decision is hard to reverse, surprising without its
  rationale, and the result of a real trade-off. Write it when the decision is
  made, before implementation or immediately when it crystallizes—not afterward
  to justify task completion.
- Accepted ADR content is immutable. A superseded ADR changes only its status and
  link to the newly authoritative ADR.
- Add a glossary term only for project-specific language future tasks must use
  consistently. Keep definitions implementation-free and organize terms by
  concept, never by the task or ADR that introduced them.
- One ADR or glossary section landing with each task is a review smell. Stop and
  verify that the task actually surfaced a durable decision or reusable term.

## Dormant carriers

- Default-EXCLUDE excludes legacy doctrine, not planned end-state needs. Before
  calling an unreached path dead, test it against the layer roadmap: a path with
  a named consuming layer is a **dormant carrier**; a path without one is
  speculative and remains excluded.
- Keep a dormant carrier covered at its seam. Its inline documentation must name
  the consuming layer and explain why the current call graph does not yet reach
  it, so implementation and review briefs preserve that context.
- A dormant carrier may be removed only by a new ruling that withdraws its
  roadmap obligation or establishes a different carrier for it; an empty call
  graph is not such a ruling. In a NORN-bound work session, consult Mimir
  artifact NORN-a73 for carriers removed before this doctrine was explicit;
  its source commits are re-derivation templates, not reversions to replay.

## How we work

- **No broken windows.** If you find a bug or defect, even if you didn't cause it, it is now *your* responsibility to either fix it or file it. Work with the user to understand which is the right choice.
- **Never push to main.** All work should be done in a branch or worktree and pushed as a PR. The PR is the user review gate
- **Small meaningful commits.** Create useful checkpoints on long tasks, that indicate a working point in time.
- **Plan verification.** Check [which changes need full regression](docs/ci.md#local-runs). Run the required lanes on the merge candidate with their prescribed build settings. Size adversarial review to the risk. Before closing a task, get that review from another agent and present the PR for human review.
- **Keep cargo dependencies current.** Cargo dependencies move by hand: `.github/dependabot.yml` tracks only GitHub Actions. When a bump needs a small code migration, make the migration with the bump rather than letting breaking-API bumps pile up. Run the architecture gate (`cargo test -p norn-testkit --test architecture`) on every bump: a workspace edge must be in the dependency allowlist in `docs/architecture.md`, and a crate declared isolated must still link nothing under the default selection.
- **On a user-visible behavior fork, the least surprising answer wins.** For ordering, case handling and matching semantics, do what Obsidian, other mainstream Markdown vault tools and file browsers already do. Check them first and name what you checked in the recommendation. ADR 0040 rules this for links. The same posture settled that tags compare under `fold_tag` in `norn-wire`, which lowercases each character on its own, and that paths answer in ASCII-folded order, then bytewise, as `(path COLLATE NOCASE, path)`, whether or not the root folds.
- **A brief transient window that no read observes takes the least-effort answer.** When a question concerns only a short internal state that the read contract in `docs/architecture.md` already keeps from readers, choose the least-effort option and state the accepted window in an inline comment. Do not add machinery for correctness inside the window. This does not extend to anything a read can observe, to steady-state correctness, or to a read that blocks another read.

## Performance posture

- **Performance is a design goal.** This rewrite exists to beat the legacy line. A quadratic or seconds-long worst case on a real path is a defect, not a declared limit. Look for a formulation whose cost follows the documents or links the work touches, measure release-build timings early, and pair every clock with a logical counter. Offer a quadratic worst case only as a clearly flagged non-default option.
- **Warm operations come first.** Reads and writes on an attached vault matter far more than a from-zero build reaching Ready. A cold-path slowdown is acceptable when it buys correctness or enables later work and stays below human scale. Only human-scale changes merit investigation: a 100 ms operation growing toward a second, or a per-item cost that multiplies to a quarter of a second or more. Microsecond-level warm deltas are not worth chasing.
- **Prove shortcuts.** Test both sides of the condition that lets you skip work. Compare the full answer or resulting state with the original path.
- **Validate before timing.** Use [known-answer workloads](docs/performance.md#workloads) or assert the expected result in a custom probe. Use the same fixture, driver and timing boundary on both builds. Remeasure paths changed in review.
- **A measured human-scale loss, warm or cold, is a defect to diagnose, not a trade-off to recommend.** Compare each clock with the best known time on current main and, where available, legacy Norn 0.48.3. Legacy reports no first reads and built 10,000 documents in about 3.8 s. Even in prototypes, the maintainer decides what users receive and when.

## Format evolution

- Authored config, schemas, machine files and derived databases change additively
  and compatibly where they can. Do not change what an existing field means.
- The first incompatible change to an authored or machine format ships a tested,
  lossless reverse step, or documents why a downgrade across it must stop. Do not
  write speculative reverse steps ahead of that change.
- Rewriting authored files goes through its own preview and approval under the plan
  and applier rules, with drift and comment preservation and the registered schema
  source.
- `norn serve --check` must classify every format a change touches, and a newer
  format than the reader knows must fail closed or rebuild only reproducible state
  ([the installation check](docs/architecture.md#the-installation-check)).

## Public material

- norn is a generic Markdown vault tool. Committed and public material (docs, examples, fixtures, skill templates, package text, commit messages and PR text) never names a maintainer's private vault or its notes. Use generic field and folder names. Public agent harnesses, such as Claude Code, Codex, OpenCode, OpenClaw, Hermes and Pi, may be named as example consumers.
- The ADR corpus is self-contained. An ADR carries no work-tracker id (`NORN-*`, `NRN-*`) and names no consumer project ("a consumer project" instead). A private design note appears as an italic title, never as a link. Work-tracker ids are allowed outside the ADR corpus, as in this file and `docs/architecture.md`.

## Pre-release posture

`norn` is pre-1.0 with no known or supported external consumers yet. This is the window for breaking changes without coordinating upgrades — churn is cheap until 1.0. Regardless, though we don't avoid breaking changes at this stage, we cause them thoughtfully and discuss them before hand.
