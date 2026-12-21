# Page through `find` matches

```sh
norn find --vault notes --type note --col status --limit 1 --format json
```

MCP · `find`

```json
{"vault":{"by":"name","name":"notes"},"predicates":[{"op":"eq","key":"type","value":"note"}],"columns":[{"col":"field","key":"status"}],"limit":1}
```

All predicates must match. Use `[]` for none. Resolve `unsatisfied` (exit 3) before trusting zero rows.

Read `report.page.rows`. Repeat unchanged with `report.page.next` as `after` or `--cursor` until null. Check `moved` between pages.

# Read with `get`

Empty `columns` returns paths for find and potentially large records for get. Specify a path to resolve ambiguity. Sections and blocks (`plan#^id`) require empty columns.

```sh
norn get --vault notes 'projects/plan#Next steps' --format json
```

MCP · `get`

```json
{"vault":{"by":"name","name":"notes"},"target":"projects/plan#Next steps","columns":[]}
```

Check truncation against `byte_length` (bytes) or `total` (items). Page links with `--collection links` or `"collection":"links"` and empty columns.
