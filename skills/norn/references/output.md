# Parse CLI output

The human table stays the default on terminals and pipes. Use `--format json` for one report object. For a vault read this matches MCP’s `structuredContent`.

For `--format jsonl`, check the report shape.

- A paged row listing, or a `get` of several targets, emits one `{"type":"row",…}` line per result, followed by a single `{"type":"meta",…}` line. Even an empty page needs the metadata line. A missing final line means an incomplete stream.
- Other reports, including previews, token lists and registration lists, produce one JSON object on one line.

Check the exit code and any unsatisfied filters. Keep continuation and warning data when extracting rows. Use the typed fields to distinguish absent, null and the literal string `"null"`.

## Where to look

A completed report goes to stdout even when the request needs attention. Warnings go to stderr. In machine formats each has `"type":"warning"`.

Failures normally leave stdout empty. A two-stage command can preserve the first result there. For example, init may register a directory and then fail to write the starter. Check the registration before repeating anything.

- A host refusal on stderr carries `class` and `error.code`, `error.message` and `error.detail`.
- A local error on stderr carries `error.code`, `error.exitCode`, `error.message` and `error.hints`. A submitted resolved plan can appear in `error.detail.plan` when the outcome is unknown.
- An answer to a write names its audit `record`. `record.unsaved` does not mean the write failed.
- Read `doctor` and `serve --check` reports on stdout even on failure.

For a numeric status see [exit codes](exits.md).
