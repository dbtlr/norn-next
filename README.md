# norn

Deterministic tooling for querying, validating, and maintaining Markdown vaults
through user-defined vault schemas. Norn keeps a vault consistent — valid
frontmatter, accurate queries, planned mutations — so humans and agents can share
one vault without drift.

**Status:** early development; no releases yet.

- [Architecture](docs/architecture.md) — the invariant spine and crate map.
- [Connecting an MCP client](docs/mcp.md) — the `/mcp` endpoint, its token file and its tools.
- [Decisions](docs/decisions/README.md) — the ADR index.

## Register a vault

Register a vault directory under a name and check its status. A command
starts this channel's host in the background when none is running, and the
host exits after 30 minutes without requests. To keep a host in a terminal
instead, run `norn serve` first.

```sh
norn vault register ~/notes --name notes
norn vault list
norn vault status --vault notes
```

`vault resolve` shows which registration contains the working directory, or
the name the host suggests for it. `vault set` changes a registration's root,
schema file or watch backend, `vault reload` activates edited control files
(`--dry-run` only validates them), and `vault unregister` removes a
registration without touching its documents. `vault status` without
`--vault` summarizes every registration.

When you select a vault by directory, the command keeps the registration the
host found, even if it reconnects. If the name now refers to a different
registration, the command stops with `host/registration-changed` (exit 22).
Check `norn vault resolve` in the same directory before trying again.
An explicit `--vault NAME` selects the registration currently serving that name.

## Read documents

Select a registered vault by name or run inside one. `-C DIR` selects the
vault containing `DIR`. Use `describe` to inspect the available fields,
`find` to list matching documents, and `get` to read a document or section.

```sh
norn --vault notes describe --facets observed_field
norn --vault notes find --eq type:note --col status --limit 20
norn --vault notes get 'projects/plan#Next steps'
norn --vault notes get projects/plan --collection links --limit 10
```

Use `--col field:body` for a frontmatter field named `body`. The built-in
`--col body` selects document text. When a body or nested collection is
truncated, the human view shows its full size.

## Search documents

`search` ranks documents by relevance to a plain-text query. A bare search
uses every available ranking method, just like `--mode hybrid`. The current
`norn serve` build provides full-text search (`--mode lexical`). Requesting
`--mode semantic` requires a host with a vector engine. If the engine is
unavailable, the command reports the refusal.

Use `--no-lexical` or `--no-vector` to exclude a method from the default
selection. Omit `--mode` when using either flag. Search supports the column
options and filters from `find` except `--resolves`. Use `find --resolves` to
list the documents a target names. Passing `--resolves` to `search` returns
the ranked results with an unsatisfied filter and exit 3.

```sh
norn --vault notes search 'release plan' --tag work --col status
norn --vault notes search plan --mode lexical --explain
norn --vault notes search -- -draft
```

Use `--min-score` to set a score threshold, `--limit` to bound the page and
`--cursor` to continue. With `--explain`, a single ranking shows the scoring
method and native score. A combined ranking shows each method's rank and
contribution to the score. Scores, order and cursors stay the same. Over
MCP, set `explain` to `true` in the `search` arguments.

## Count documents

Omit `--by` to count matching documents. Repeat it to group by multiple
keys. Use `--by tag` for vault tags and `--by field:tag` for a frontmatter
field named `tag`.

```sh
norn --vault notes count --by status
norn -C ~/notes count --by status --eq type:article --format json
```

Repeat `--where KEY=VALUE` to require every filter. Use a nonempty,
comma-separated list to match any listed value, as in `--where 'status=[draft,review]'`.
Bare list items are trimmed. Double quotes preserve spaces and commas, as in
`--where 'title=["Smith, J.","Jones, A."]'`. Double-quote the whole value for
literal brackets (`--where 'status="[draft]"'`), or use `--eq 'status:[draft]'`.
Values such as `001` and `true` pass to the host as text.

When no vault contains the selected directory, `count` exits 21 and prints
setup guidance. The `vault resolve` lookup itself succeeds and suggests a name.

The default table quotes text. The `(absent)` group includes documents with
no scalar value for the field and those whose value cannot be read as the
type the vault uses to order that field. A document with several values can
appear in several groups, so adding the counts can overstate the number of
documents.

Use `--limit` to bound a page and `--cursor` to continue it. JSON includes
the complete answer. With `--format jsonl`, each group gets one row line and
a final metadata line completes the page, even when there are no rows. Exit 3
means the answer includes parts of the request the host could not satisfy.
[CLI outcomes](docs/architecture.md#cli-entry-and-document-reads) lists the other exits.

## Validate documents

```sh
norn --vault notes validate --path 'projects/**' --limit 20
norn --vault notes validate --severity error --summary --format json
```

Each page and summary includes `has_errors` for the entire filtered result.
An error on an earlier or later page still counts. Exit 4 means at least one
matching error was found. If the host could only honor part of the request,
the command exits 3 and keeps both the verdict and the unsatisfied parts in
the report. A successful check with no matching errors exits 0.

## Help and connections

Run `norn -h` for a summary and `norn vault --help` to list vault commands.
For examples, run `norn count --help` or `norn vault register --help`.
Supply `--config` and `--port` before or after the command to
override the endpoint. A command given either option only connects: when no
host answers there, it prints the `norn serve` command that starts one.
Attach filenames beginning with a hyphen, as in `--config=-settings.toml`.

While the host builds or checks a vault, the CLI reports progress on stderr
in human mode. It stops waiting after 60 seconds without progress. `--timeout 30s` caps the whole wait,
starting the host included. A host started in the background logs to
`$XDG_STATE_HOME/norn/serve.log` (by default `~/.local/state/norn/serve.log`),
which rotates at 5 MiB and keeps one previous file. Development builds use
the `norn-dev` directory under the same state base. A host started with
`norn serve` logs to its terminal.

## Development process recovery

`scripts/norn-process` runs Norn's non-shipping process-supervision tool. The
launcher finds the repository from its own path, so callers can use it from any
working directory. It uses `CARGO` when nonempty, otherwise `cargo`.

```sh
./scripts/norn-process reap
./scripts/norn-process report --since-unix-ms 1787266800000
```

`reap` writes one JSON object to stdout. The object contains `found`, `cleaned`,
`refused`, and `errors` counts, plus one entry for each stale registration. A
completed operation exits with status 0, including an operation that cleans or
refuses a group. A group-level error stays in the JSON and produces a nonzero
status. A command-boundary error produces a nonzero status and writes a
diagnostic to stderr.

`report` writes the durable audit events. Without `--since-unix-ms`, the report
contains all events and sets `since_unix_ms` to `null`. With the option, the
report contains events at or after the supplied Unix time in milliseconds and
echoes that value in `since_unix_ms`.

Automation owns the schedule, the report cutoff, and any message produced from
the JSON. The launcher and the `norn-process` binary do not enter Norn release
packages.

## License

[MIT](LICENSE)
