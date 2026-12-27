# Replace text with `edit`

Require exactly one match. Repeated `--edit` JSON objects or MCP edits run in order.

```sh
norn edit --vault notes projects/plan.md --replace 'Ship the release plan.' --content 'Ship tomorrow.' --dry-run --format json
```

MCP · `preview`

```json
{"action":"edit","arguments":{"vault":{"by":"name","name":"notes"},"path":"projects/plan.md","edits":[{"edit":"str_replace","old_str":"Ship the release plan.","new_str":"Ship tomorrow."}]}}
```
