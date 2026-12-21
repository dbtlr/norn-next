# Change fields with `set`

Save previews privately in fresh files.

```sh
norn set --vault notes projects/plan.md --set status=done --dry-run --format json > preview.json
```

MCP · `set_preview`

```json
{"vault":{"by":"name","name":"notes"},"path":"projects/plan.md","changes":[{"change":"set","field":"status","value":"done"}]}
```

Use `path` or `where`. CLI `--set` preserves `001`. For booleans use `--set-json done=true` or MCP `"value":true`. Quote numeric IDs. Integers are signed 64-bit. `--push` appends, `--pop` removes matches and `--remove` deletes a key.
