# Preview one batch with `repair`

```sh
norn repair --vault notes --kind link/broken --threshold declared --dry-run --format json
```

MCP · `repair_preview`

```json
{"vault":{"by":"name","name":"notes"},"kinds":["link/broken"],"threshold":"declared"}
```

`declared` selects schema fixes. Default `derived` includes unique answers. Opt into `suggested` only for guesses you will review. Inspect operations and `report.plan.provenance.skipped`. Skipped findings remain unresolved. Family `link/*` grows with upgrades; exact kinds pin it.

A missing heading may get a guess, a missing block or `field/wrong-target-type` never does. Preview both missing kinds with their shorthand:

```sh
norn repair --vault notes --kind link/missing-anchor --threshold suggested --dry-run --format json
```

MCP · `repair_preview`

```json
{"vault":{"by":"name","name":"notes"},"kinds":["link/missing-anchor"],"threshold":"suggested"}
```

Direct MCP `repair` writes immediately. After approval pass `report.plan` unchanged to `apply` as `plan`, or save it privately and run `norn apply plan.json --yes`. [Validate](validate.md) again.

A batch may exceed its finding limit to finish a document. Continue the same selection with `report.plan.provenance.cursor` as `after` or `--cursor`. Review each batch.
