# Page `find` matches

```sh
norn find --vault notes --type note --col status --limit 1 --format json
```

MCP · `find`

```json
{"vault":{"by":"name","name":"notes"},"predicates":[{"op":"eq","key":"type","value":"note"}],"columns":[{"col":"field","key":"status"}],"limit":1}
```

All predicates must match; `[]` matches all. Resolve `unsatisfied` (exit 3) before trusting results.

Read `report.page.rows`; repeat with `report.page.next` as `after`/`--cursor` until null; check `moved`.

# Read with `get`

Empty `columns`: find returns paths, get may be large. Disambiguate by path. Sections, blocks (`plan#^id`) and collections require it.

```sh
norn get --vault notes 'projects/plan#Next steps' --format json
```

MCP · `get`

```json
{"vault":{"by":"name","name":"notes"},"target":"projects/plan#Next steps","columns":[]}
```

Guard writes: read `--col content_hash`, add `{"condition":"content_hash","path":PATH,"hash":HASH}` to `--condition`/`conditions`.

Check truncation: `byte_length` bytes, `total` items. Page links with `--collection links` (`"collection":"links"`).
