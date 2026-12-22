# Inspect a vault with `describe`

Use `observed_field` for fields in documents, `declared_field` for schema declarations or `creation_rule` to learn how to create a note. Name `folder` for folders directly holding notes (root is `.`): observed, not a `rule`'s allowed paths.

```sh
norn describe --vault notes --facets rule --format json
```

MCP · `describe`

```json
{"vault":{"by":"name","name":"notes"},"facets":["rule"]}
```

## Rank matches with `search`

Check `report.ladder` for the methods used. `--explain` shows scores. An unavailable method can refuse.

```sh
norn search --vault notes 'release plan' --limit 5 --format json
```

MCP · `search`

```json
{"vault":{"by":"name","name":"notes"},"query":"release plan","predicates":[],"rungs":{"select":"enabled","without":[]},"columns":[],"limit":5}
```

## Group documents with `count`

For a total omit CLI `--by` or send MCP `by` as `[]`. Continue with `report.next`. Groups overlap; do not sum them.

Each `kind` is `value`, `missing` (as `--missing` finds) or `no_usable_value` (empty list, invalid date).

```sh
norn count --vault notes --by status --format json
```

MCP · `count`

```json
{"vault":{"by":"name","name":"notes"},"predicates":[],"by":[{"by":"field","key":"status"}]}
```

For search use `report.page.next`. Repeat the query with it as `after` or CLI `--cursor`. Check `moved` before combining pages. `--by tag` is vault tags, `--by field:tag` a field called tag.
