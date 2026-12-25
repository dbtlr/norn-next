# List archived audit histories with `audit archives`

Unregistering a vault archives its audit history. An archive is reached by its history ID alone, never by the vault's name.

```sh
norn audit archives --limit 20 --format json
```

MCP · `audit_archives`

```json
{"limit":20}
```

Continue with `next` as `after`, or as `--cursor` on the CLI. `contents.records` of 0 is an archive with no record. `state` = `unreadable` gives the cause: report it and delete none of the files.

# Leave `audit purge` to the user

A purge deletes one archive for good. It ends the evidence of what was changed, so only the user runs it, and no MCP tool offers it. Never give `--approve` yourself, even with a token at hand. Give the user the ID and this command. It deletes nothing, exits 22 and shows what would go with the token that approves it.

```sh
norn audit purge 00112233445566778899aabbccddeeff
```
