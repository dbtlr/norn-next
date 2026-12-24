# Inspect with `validate`

```sh
norn validate --vault notes --summary --format json
```

MCP · `validate`

```json
{"vault":{"by":"name","name":"notes"},"predicates":[],"kinds":[],"summary":true}
```

Check `unsatisfied` first (exit 3). Any selected error exits 4. Warnings exit 0: read `report.by_kind`.

For rows drop `--summary` (`summary` false). Filter by document, rule, exact severity, field, target, kind or family `link/*`. `link/missing-anchor` selects missing headings and blocks. Repeat with `report.page.next` as `after`/`--cursor`.
