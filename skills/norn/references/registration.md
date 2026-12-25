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

MCP takes the absolute directory. The CLI resolves the working directory or `-C DIR`. On ambiguity or registration change (22) resolve again before writing.

On MCP, pass the returned `registration` object as `name` to set or unregister only that one.

# Immediate changes with `vault register`, `vault set` and `vault unregister`

Choose only an authorized action. `--schema FILE` names an external schema.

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

Audit settings are CLI only. Change them alone and only when the user asks: `--audit-detail full` stores whole notes, an age limit drops records.

```sh
norn vault set --vault notes --audit-max-age 365 --format json
```

Unregistering keeps documents, archives audit history and discards derived state unless kept.

```sh
norn vault unregister --vault scratch --keep-state --format json
```

MCP · `vault_unregister`

```json
{"name":"scratch","keep_state":true}
```

For `host/entry-held` wait for the named work to finish before retrying.
