# norn

## Principles and architecture

Read [the product principles](docs/principles.md) for the choices that guide
Norn. [Architecture](docs/architecture.md) defines the system boundaries,
crate responsibilities and dependency allowlist. Read it before changing
structure, adding a crate or changing what a crate can access. Use the
[glossary](docs/glossary.md) for project language. Discuss a conflict with
a principle or architecture constraint before changing either.

## Durable records

- Edit the relevant living document in place when a choice changes. Keep the
  reason a future contributor needs to make a similar decision. Git keeps
  the history. Retired decisions have no authority over current work.
- Keep mechanism details with the code, tests or workflows that own them.
  Task annotations hold implementation choices, evidence, measurements,
  limitations and follow-ups. Session logs hold the wider narrative.
- Use the `documentation` skill for glossary work. Add only project-specific
  language that future tasks need. Keep definitions independent of the
  implementation and organize them by concept.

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

- **Keep the agent skill current.** When changing CLI commands, options or
  MCP tools, update the relevant task guide and executable examples. Follow
  [the skill maintenance and token budget checks](skills/norn/README.md#maintaining-the-skill).

- **Use Loom's guide for CLI code.** When changing `norn-client` or `norn-console`,
  use the `loom-rust` skill for the Loom crates. Norn's architecture, crate layout,
  `clippy.toml` and [CLI guide](docs/cli.md), including its
  [exit codes](docs/cli.md#cli-outcomes), take precedence over it. Norn builds and ships through its own
  [release process](docs/release.md) and keeps no change fragments, so follow that
  in place of the skill's toolchain and shipping guides and `loom-changelog`.
  Loom generates both skills under `.agents/skills/`. With each Loom crate bump,
  refresh them from the repository root by running only `loom init --only skill`,
  with the newest [`loom` release](https://github.com/dbtlr/loomcli/releases). Its
  version is its own: `metadata.version` in `loom-rust` names the crate version it covers. Put
  Norn's own rules here, not in the generated files.

- **Compose human output from the output standard.** The
  [CLI output standard](docs/cli-output.md) governs what a command prints. Build
  the human output of a new or changed command from its primitives.

- **No broken windows.** If you find a bug or defect, even if you didn't cause it, it is now *your* responsibility to either fix it or file it. Work with the user to understand which is the right choice.
- **Never push to main.** All work should be done in a branch or worktree and pushed as a PR. The PR is the user review gate
- **Small meaningful commits.** Create useful checkpoints on long tasks, that indicate a working point in time.
- **Plan verification.** Check [which changes need full regression](docs/ci.md#local-runs). Run the required lanes on the merge candidate with their prescribed build settings. Size adversarial review to the risk. Before closing a task, get that review from another agent and present the PR for human review.
- **Keep cargo dependencies current.** Cargo dependencies move by hand: `.github/dependabot.yml` tracks only GitHub Actions. When a bump needs a small code migration, make the migration with the bump rather than letting breaking-API bumps pile up. Run the architecture gate (`cargo test -p norn-testkit --test architecture`) on every bump: a workspace edge must be in the dependency allowlist in `docs/architecture.md`, and a crate declared isolated must still link nothing under the default selection. Also run `cargo test -p norn-testkit --test feature_unification`: a bump that changes a third-party feature set must update the `unify` feature in `crates/norn-workspace-hack/Cargo.toml`, which that test holds to the `cargo test --workspace` graph.
- **Check compatibility before choosing new behavior.** Follow the [Obsidian principle](docs/principles.md#documents-must-work-in-obsidian). Check the [recorded link cases](tests/fixtures/obsidian-links/README.md) and the tag and link tests. For ordering, case handling and matching, check Obsidian, other mainstream Markdown vault tools and file browsers. Name what you checked in the recommendation.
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
- Keep the principles and architecture self-contained. Leave task ids and private project names out of both.

## Pre-release posture

`norn` is pre-1.0 with no known or supported external consumers yet. This is the window for breaking changes without coordinating upgrades — churn is cheap until 1.0. Regardless, though we don't avoid breaking changes at this stage, we cause them thoughtfully and discuss them before hand.
