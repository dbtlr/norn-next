# Identify the vault with `vault list` and `vault resolve`

```sh
norn vault list --format json
```

MCP · `vault_list`

```json
{}
```

```sh
norn vault resolve -C notes --format json
```

MCP · `vault_resolve`

```json
{"directory":"/vaults/notes"}
```

Substitute the absolute directory on MCP. Without `--vault` the CLI resolves the working directory or `-C DIR`. An unregistered directory gets a suggested name. An inaccessible registered root needs attention (25). On ambiguity or registration change (22) resolve again before writing.

Names follow current registrations. To pin one on MCP, use `by` = `resolved` with the returned `registration` in `vault`, or pass that object as `name` to set or unregister.

# Immediate changes with `vault register`, `vault set` and `vault unregister`

Choose only an authorized action. The root must exist. Use `--schema FILE` for an external schema.

```sh
norn vault register ./notes --name notes --format json
```

MCP · `vault_register`

```json
{"registration":{"name":"notes","root":"/vaults/notes"}}
```

```sh
norn vault set --vault notes --watch poll --format json
```

MCP · `vault_set`

```json
{"name":"notes","root":{"change":"keep"},"schema_source":{"change":"keep"},"poll_backend":{"change":"set","value":"poll"}}
```

Unregistering preserves documents but discards derived state unless kept explicitly.

```sh
norn vault unregister --vault scratch --keep-state --format json
```

MCP · `vault_unregister`

```json
{"name":"scratch","keep_state":true}
```

For `host/entry-held` wait for the named work to finish before retrying.
