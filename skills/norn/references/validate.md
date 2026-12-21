# Inspect findings with `validate`

```sh
norn validate --vault notes --summary --format json
```

MCP · `validate`

```json
{"vault":{"by":"name","name":"notes"},"predicates":[],"kinds":[],"summary":true}
```

Check `unsatisfied` first (exit 3). Inspect `report.by_kind` for link warnings even when `report.has_errors` is false (exit 0). Errors on any page give exit 4.

For rows omit `--summary` or set `summary` false. Filter by kind, severity, rule or document. Pass `report.page.next` as `after` or `--cursor` without changing filters.
