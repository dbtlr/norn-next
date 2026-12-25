# Read what Norn changed with `audit`

Lists the changes Norn made or refused, newest first. Edits made outside Norn are not in it. To see what one change did, pass the `record.id` its answer gave as `record`.

```sh
norn audit --vault notes --path projects/plan.md --limit 20 --format json
```

MCP · `audit`

```json
{"vault":{"by":"name","name":"notes"},"path":"projects/plan.md","limit":20}
```

Also filter by `since`, `until`, `record` and `outcomes` (CLI `--outcome`, repeatable). All must match. `path` is a file or folder, not a pattern, and finds both names of a move. A day or time without an offset is in the host's zone. Gap and recovery marks obey the time range and no other filter: records before a gap are in another history. Continue with `next` as `after`, or `--cursor`.

- `complete`, `unchanged`: every target stands as planned.
- `refused`, `failed`: no target was written.
- `interrupted`: check each target's `result`.
- `unknown`: Norn cannot say. Read the files: `observed` is what stood there later, not proof of who wrote it. Never retry blindly.
- `pending`: no outcome saved yet. It still runs, its host stopped, or the save failed.

A list shows few targets. Compare `target_count`. `holds_text` means that the record stores note text. Name it to read that, only when the task needs it.

# Save a history with `audit export`

CLI only. Takes the same filters. Without its last line (`"type":"end"`) an export is incomplete. Note text can be in it, so ask where it may go.

```sh
norn audit export --vault notes --output notes-audit.jsonl
```

# List archives with `audit archives`

Unregistering a vault archives its history. Only the history ID reaches it: pass it as `history` in place of `vault`.

```sh
norn audit archives --limit 20 --format json
```

MCP · `audit_archives`

```json
{"limit":20}
```

Continue with `next` as `after`, or `--cursor`. `contents.records` of 0 is an archive with no record. `state` = `unreadable` gives the cause: report it and delete none of the files.

# Leave `audit purge` to the user

A purge deletes one archive for good. It ends the evidence of what was changed, so only the user runs it, and no MCP tool offers it. Never give `--approve` yourself, even with a token at hand. Give the user the ID and this command. It deletes nothing, exits 22 and shows what would go with the token that approves it.

```sh
norn audit purge 00112233445566778899aabbccddeeff
```
