# Relocate with `move`

```sh
norn move --vault notes projects/plan.md archive/plan.md --dry-run --format json
```

MCP · `move_preview`

```json
{"vault":{"by":"name","name":"notes"},"from":"projects/plan.md","to":"archive/plan.md"}
```

Check files left behind and each `cascade` of link rewrites. Report skipped links even in changed files, and broken, ambiguous or retargeted links even in untouched files.

# Redirect backlinks with `delete`

Backlinks block deletion unless redirected or explicitly left broken (`--allow-broken-links`). Get approval for either choice.

```sh
norn delete --vault notes obsolete.md --rewrite-to projects/current --dry-run --format json
```

MCP · `delete_preview`

```json
{"vault":{"by":"name","name":"notes"},"path":"obsolete.md","rewrite_to":"projects/current"}
```

# Retarget with `rewrite-wikilink`

```sh
norn rewrite-wikilink --vault notes old-plan projects/plan --dry-run --format json
```

MCP · `rewrite_wikilink_preview`

```json
{"vault":{"by":"name","name":"notes"},"old":"old-plan","new":"projects/plan"}
```

Use whole targets. Missing sources select broken wikilinks. Destinations must resolve uniquely. Anchors, titles and embeds stay.

After approval pass the intact `report.plan` as `plan` to `apply`, or save it privately and run `norn apply plan.json --yes`.
