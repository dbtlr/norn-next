# Inspect findings with `validate`

```sh
norn validate --vault notes --summary --format json
```

MCP · `validate`

```json
{"vault":{"by":"name","name":"notes"},"predicates":[],"kinds":[],"summary":true}
```

Check `unsatisfied` first (exit 3). An error on any page exits 4. Warnings exit 0: read `report.by_kind`.

For rows drop `--summary` (`summary` false). Filter by document, rule, severity or kind. `link/missing-anchor` selects `link/missing-heading` and `link/missing-block`. Pass `report.page.next` as `after` or `--cursor` with the same filters.
