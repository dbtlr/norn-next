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

Start the host with `norn serve`. In another terminal, register a vault
directory under a name and check its status.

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

## Count documents by field

Select a registered vault by name or run inside one. `-C DIR` selects the
vault containing `DIR`. For example, to count notes by their status and then
restrict the count to articles, run

```sh
norn --vault notes count --by status
norn -C ~/notes count --by status --eq type:article --format json
```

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
[CLI outcomes](docs/architecture.md#cli-entry-and-grouped-count) lists the other exits.

Run `norn -h` for a summary, or `norn count --help` and `norn vault --help`
for examples. Supply `--config` and `--port` before or after the command to
override the endpoint.
Attach filenames beginning with a hyphen, as in `--config=-settings.toml`.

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
