# Whole file with `cat`

```sh
norn cat --vault notes projects/plan
```

MCP · `cat`

```json
{"vault":{"by":"name","name":"notes"},"target":"projects/plan"}
```

CLI stdout is the exact file, so redirect it to save a copy. It replaces the older `get --format markdown`. Over MCP read `report.text`.

`report.content_hash` covers exactly that text. Guard a write with `{"condition":"content_hash","path":PATH,"hash":HASH}` in `conditions`. On the CLI, HASH is `sha256:` plus the SHA-256 of the printed bytes, not `get --col content_hash`.

The text can be newer than the index. A file over 8 MiB, not UTF-8, unreadable, excluded or still changing is refused as `vault/source-refused`. A save paused midway can read part-written; that text's hash refuses the write once the save completes. Read long notes by section with `get`.
