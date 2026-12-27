# Preview one batch with `repair`

```sh
norn repair --vault notes --kind link/broken --threshold declared --dry-run --format json
```

MCP · `preview`

```json
{"action":"repair","arguments":{"vault":{"by":"name","name":"notes"},"kinds":["link/broken"],"threshold":"declared"}}
```

`declared` selects schema fixes. Default `derived` includes unique answers. Opt into `suggested` only for guesses you will review. Skipped findings remain unresolved. List them in `report.plan.provenance.skipped` (MCP: `"answer":"full"` beside `arguments`). Family `link/*` grows with upgrades; exact kinds pin it.

A missing heading may get a guess, a missing block or `field/wrong-target-type` never does. Preview both kinds:

```sh
norn repair --vault notes --kind link/missing-anchor --threshold suggested --dry-run --format json
```

MCP · `preview`

```json
{"action":"repair","arguments":{"vault":{"by":"name","name":"notes"},"kinds":["link/missing-anchor"],"threshold":"suggested"}}
```

After approval call MCP `repair` with the same `arguments` and `approval` as `approve`, or save `report.plan` privately and run `norn apply plan.json --yes`. [Validate](validate.md) again.

Continue the same selection with its `cursor` as `after` or `--cursor`. Review each batch.
