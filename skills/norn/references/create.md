# Create with `new`

```sh
norn new --vault notes projects/ideas.md --content '# Ideas' --dry-run --format json
```

MCP · `preview`

```json
{"action":"new","arguments":{"vault":{"by":"name","name":"notes"},"path":"projects/ideas.md","content":"# Ideas"}}
```

At an explicit path, supply the full Markdown.

For a creation rule, omit the path and give `--as` and any `--var` values (MCP `as` and `variables`). For inbox capture, omit the path and rule. Keep any supplied note text: pass it with CLI `--content` or `--stdin`, or use MCP `body` instead of `content`.

After approval call MCP `new` with the same `arguments` and `approval` as `approve`, or save `report.plan` privately and run `norn apply plan.json --yes`.

[Validate](validate.md) after creation. No preview reports broken links in the new text.
