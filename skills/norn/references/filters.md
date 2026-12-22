# Filters and columns

All must match.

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
- Only `--where` reads lists. Double-quote comma items.
- `--on due:YYYY-MM-DD`: written day; `today`: host's.
- Also `--ends-with`, `--contains`: literal, case-sensitive.
- `--missing`: absent or null. `--has`: a value.
- `--tag area` includes `area/work`, writes too; `--tag-exact` doesn't.
- `--links-to`: all links to a target. `--resolves` (find, set): candidates.
- Escape: `--eq tag:x`, `--col field:body`.
