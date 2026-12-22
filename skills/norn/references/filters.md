# Choose filters and columns

Every predicate must match. Use membership for alternatives.

```sh
norn find --vault notes --where 'status=[draft,review]' --col status --format json
```

MCP · `find`

```json
{"vault":{"by":"name","name":"notes"},"predicates":[{"op":"in","key":"status","values":["draft","review"]}],"columns":[{"col":"field","key":"status"}]}
```

Continue the same query with `report.page.next` as `after` or `--cursor`.

CLI `--type note` means `--eq type:note`, except on set and repair or for reserved names.

- Only `--where` reads lists. Double-quote items with commas. Use `--eq` for literal brackets.
- `--on due:2026-12-21` matches dates written that day, offset ignored. `today` is the host's day, kept across pages.
- `--missing FIELD` matches absent or null (blank), `--has FIELD` any value.
- `--tag area/work` is the full vault tag, `--eq tag:work` a field.
- `--links-to TARGET` finds backlinks. `--resolves TARGET` selects candidates, on find and set only.
- Escape built-ins with `--col field:body` or MCP `{"col":"field","key":"body"}`.
