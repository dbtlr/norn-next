# Inspect with `describe`

`observed_field` lists note fields, `declared_field` the schema's, `creation_rule` how to create a note, `folder` folders directly holding notes (root `.`), not a `rule`'s allowed paths.

```sh
norn describe --vault notes --facets rule --format json
```

MCP · `describe`

```json
{"vault":{"by":"name","name":"notes"},"facets":["rule"]}
```

## Rank with `search`

`report.ladder` lists methods used. `--explain` shows scores. Unavailable methods can refuse.

```sh
norn search --vault notes 'release plan' --limit 5 --format json
```

MCP · `search`

```json
{"vault":{"by":"name","name":"notes"},"query":"release plan","predicates":[],"rungs":{"select":"enabled","without":[]},"columns":[],"limit":5}
```

## Group with `count`

Omit `--by` (MCP `[]`) for a total. Several keys count combinations. `--summary` counts each alone: 10 (`--limit`) largest groups, declared date ranges. Groups overlap; never sum.

`kind` is `value`, `missing` (as `--missing` finds) or `no_usable_value` (`[]`, invalid date).

```sh
norn count --vault notes --by status --format json
```

MCP · `count`

```json
{"vault":{"by":"name","name":"notes"},"predicates":[],"by":[{"by":"field","key":"status"}]}
```

`--by tag` is vault tags, `--by field:tag` a `tag` field. To page repeat with `report.next` (search: `report.page.next`) as `after` or `--cursor`. Check `moved` before combining.
