# Preview control files with `init` or `vault migrate`

```sh
norn init --vault notes --dry-run --format json
```

MCP · `init_preview`

```json
{"vault":{"by":"name","name":"notes"}}
```

Init creates a starter at `.norn/schema.yaml` and preserves existing schemas. Its commented field hints declare nothing. On an unregistered directory `norn -C notes init --dry-run` previews registration only. After explicit approval `--yes --name notes` registers and creates the starter. Check both after failure.

```sh
norn vault migrate --vault notes --dry-run --format json
```

MCP · `vault_migrate_preview`

```json
{"vault":{"by":"name","name":"notes"}}
```

For `scaffolded` or `migrated`, after approval call `init` or `vault_migrate` with the plan’s `vault` and intact `report.plan` as `expected`. Omitting it requests a fresh write. `already_set_up`, `schema_elsewhere` and `already_current` need no confirmation. CLI interactive confirmation applies its own preview. Check `reload_refused` before assuming activation. If recovering control files through `apply`, reload separately.

# Check `vault status`

```sh
norn vault status --vault notes --format json
```

MCP · `vault_status`

```json
{"vault":{"by":"name","name":"notes"}}
```

# Preview `vault reload` or `vault rebuild`

```sh
norn vault reload --vault notes --dry-run --format json
```

MCP · `vault_reload`

```json
{"vault":{"by":"name","name":"notes"},"dry_run":true}
```

```sh
norn vault rebuild --vault notes --dry-run --format json
```

MCP · `vault_rebuild`

```json
{"vault":{"by":"name","name":"notes"},"dry_run":true}
```

Without dry run these act immediately. Reload activates control files after a first read attaches the vault. Schema `paths.exclude` globs take paths out of the vault: Norn neither indexes nor writes them and refuses plans that would. `paths.validation_exempt` globs keep documents indexed without schema or link findings; parse errors still show and moves out are judged. Rebuild recreates the index even for `vault/transition-withheld`. Fix malformed control files first. Discard embeddings only with user consent and fresh `regeneration.approval` in `approve_regeneration` or `--approve-regeneration`. Follow progress with status.
