# Choose filters and columns

All predicates apply.

```sh
norn find --vault notes --where 'status=[draft,review]' --eq project:beta --col status --format json
```

MCP · `find`

```json
{"vault":{"by":"name","name":"notes"},"predicates":[{"op":"in","key":"status","values":["draft","review"]},{"op":"eq","key":"project","value":"beta"}],"columns":[{"col":"field","key":"status"}]}
```

Pass `report.page.next` as `after` or `--cursor`.

`--type note` is `--eq type:note`; not on set, repair, reserved names.

- Link fields: `beta` is `[[beta]]`, not `[[projects/beta]]`.
- Only `--where` reads lists. Double-quote comma items. `--eq` keeps brackets.
- `--on due:2026-12-21`: the written day. `today`: the host's.
- `--missing`: absent or null. `--has`: a value.
- `--tag area/work`: full tag; `--eq tag:work`: field.
- `--links-to` resolves a target: all links. `--resolves` (find, set): candidates.
- Escape: `--col field:body`, MCP `{"col":"field","key":"body"}`.
