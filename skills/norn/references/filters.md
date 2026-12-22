# Choose filters and columns

Predicates narrow a selection. Use membership for alternatives.

```sh
norn find --vault notes --where 'status=[draft,review]' --col status --format json
```

MCP · `find`

```json
{"vault":{"by":"name","name":"notes"},"predicates":[{"op":"in","key":"status","values":["draft","review"]}],"columns":[{"col":"field","key":"status"}]}
```

Continue with `report.page.next` as `after` or `--cursor` on the same query.

CLI `--type note` means `--eq type:note` on find, search, count and validate. Use explicit filters for reserved names, set and repair.

- Only `--where` reads lists. Double-quote items containing commas. Use `--eq` for literal brackets.
- `--missing FIELD` matches absent or null (blank), `--has FIELD` any value. Schema-rule fields work too.
- Use `--tag area/work` for the full vault tag and `--eq tag:work` for a field.
- `--links-to TARGET` finds backlinks. `--resolves TARGET` selects candidates on find and set. Search, count and validate report it unsatisfied; repair refuses it.
- Escape built-ins with `--col field:body` or MCP `{"col":"field","key":"body"}`.
