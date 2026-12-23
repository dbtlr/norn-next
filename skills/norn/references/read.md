# Page `find` matches

```sh
norn find --vault notes --type note --col status --limit 1 --format json
```

MCP · `find`

```json
{"vault":{"by":"name","name":"notes"},"predicates":[{"op":"eq","key":"type","value":"note"}],"columns":[{"col":"field","key":"status"}],"limit":1}
```

Predicates all must match. Resolve `unsatisfied` (exit 3) first.

Read `report.page.rows`; repeat with `report.page.next` as `after`/`--cursor` until null. Check `moved`.

# Read with `get`

`#` targets and collections need empty `columns`; [`sections`](several.md) don’t. Empty can be large. Disambiguate by path.

```sh
norn get --vault notes 'projects/plan#Next steps' --format json
```

MCP · `get`

```json
{"vault":{"by":"name","name":"notes"},"target":"projects/plan#Next steps","columns":[]}
```

Guard writes: read `--col content_hash`, add `{"condition":"content_hash","path":PATH,"hash":HASH}` to `conditions` (`--condition`).

Truncation: `byte_length` bytes, `total` items. Page links: `--collection links`/`"collection":"links"`.
