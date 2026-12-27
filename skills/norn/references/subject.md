# Validate or repair one field or link

`--field owner` selects the findings about that field. The filter `--missing owner` differs: it selects notes, so every finding of a note without `owner`. Preview a repair of one field:

```sh
norn repair --vault notes --field owner --dry-run --format json
```

MCP · `preview`

```json
{"action":"repair","arguments":{"vault":{"by":"name","name":"notes"},"fields":["owner"]}}
```

`--target` (`targets`) selects the findings about links written to a target, even when no note has that name:

```sh
norn validate --vault notes --target 'projects/old plan' --format json
```

MCP · `validate`

```json
{"vault":{"by":"name","name":"notes"},"predicates":[],"kinds":[],"targets":["projects/old plan"],"summary":false}
```

`old plan` also matches `old plan#Goals`. `old plan#Goals` matches only that heading. Case, folder and extension must match the link, not the note’s name. Write a Markdown link’s heading decoded: `#My Part`, not `#My%20Part`. To match a finding’s link, copy its `target`, or `target_type.link` for `field/wrong-target-type`, unless it holds `[[`, `]]` or `](`: use `--path` and `--kind` for those. A skipped repair in `report.plan.provenance.skipped` names its `path`, `kind` and the `field` or `link` to copy into either filter, or its `tag`.

Repeat a filter for any of several values. Different filters must all match. An unknown field is refused: check `did_you_mean`.

Only selected findings are fixed, but a broken-link fix changes every link to that address in the note. Before approving read `notes` in `report.plan.provenance.citations`: they count the other links. On MCP `report.plan` needs `"answer":"full"` beside `arguments`. Then [approve and validate](repair.md) as for any batch.
