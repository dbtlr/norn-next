# Create with `new`

```sh
norn new --vault notes projects/ideas.md --content '# Ideas' --dry-run --format json
```

MCP · `new_preview`

```json
{"vault":{"by":"name","name":"notes"},"path":"projects/ideas.md","content":"# Ideas"}
```

At an explicit path, supply the full Markdown as shown above.

For a creation rule, omit the path and give `--as` and any `--var` values (MCP `as` and `variables`). For inbox capture, omit the path and rule. In either case, keep any supplied note text. Pass it with CLI `--content` or `--stdin`, or use MCP `body` instead of `content`.

After approval, pass the intact `report.plan` as `plan` to MCP `apply`, or save it privately and run `norn apply plan.json --yes`.

[Validate](validate.md) after creation. Empty `links` can miss broken links in the new text.
