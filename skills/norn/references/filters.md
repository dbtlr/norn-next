# Filters and columns

All predicates apply.

```sh
norn find --vault notes --where 'status=[draft,review]' --starts-with project:be --col status --format json
```

MCP · `find`

```json
{"vault":{"by":"name","name":"notes"},"predicates":[{"op":"in","key":"status","values":["draft","review"]},{"op":"starts_with","key":"project","value":"be"}],"columns":[{"col":"field","key":"status"}]}
```

Pass `report.page.next` as `after` or `--cursor`.

`--type note` is `--eq type:note`; not on set, repair, reserved names.

- Link fields: `beta` is `[[beta]]`, not `[[projects/beta]]`.
- Only `--where` reads lists. Double-quote comma items. `--eq` keeps brackets.
- `--on due:YYYY-MM-DD`: written day. `today`: the host's.
- Also `--ends-with`, `--contains`: literal, case-sensitive.
- `--missing`: absent or null. `--has`: a value.
- `--tag area/work`: full tag; `--eq tag:work`: field.
- `--links-to` resolves a target: all links. `--resolves` (find, set): candidates.
- Escape: `--col field:body`.
