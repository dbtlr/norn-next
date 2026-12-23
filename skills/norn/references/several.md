# Read several notes at once

One request reads 1 to 100 targets from one snapshot. Prefer it to a `get` per note.

```sh
norn get --vault notes projects/plan budget --col status --format json
```

MCP · `get`

```json
{"vault":{"by":"name","name":"notes"},"targets":["projects/plan","budget"],"columns":[{"col":"field","key":"status"}]}
```

`report.results` has one entry per target, in order, repeats included. Each names its `target` and `result`:

- `record`: `document` with the matched `path`. Check the path: a short name can match a note in another folder. `fields.state` is `unknown` for a note whose file cannot be opened. A readable note without the field has it as `absent`.
- `section` or `block`: `path` and `body`, for targets like `plan#Next steps`. Send these without columns.
- `missing` or `ambiguous`: no indexed note (one that is not UTF-8 is not indexed), or several in `head`. The other results are still good.

`unsatisfied` (exit 3) lists every missing or ambiguous target, section and block. Retry only those.

Bodies are cut at 64 KiB each and 8 MiB in all. Compare text bytes with `byte_length`. For a cut section read a subsection or use `cat`. `targets` takes no collection, limit or cursor.

On the CLI one target answers as `report.document`, not `report.results`.
