# CLI aliases

Define aliases as arrays in the channel’s `config.toml` under `$XDG_CONFIG_HOME/norn` (development uses `norn-dev`). Aliases use the channel configuration even with an explicit `--config`.

```toml
[client.aliases]
tasks = ["find", "--eq", "type:task", "--eq", "project:$1"]
mark = ["set", "$1", "--set", "status=done"]
finish = ["mark", "$1", "--yes"]
```

```sh
norn tasks "Release notes" --limit 5
norn mark projects/plan.md --dry-run
```

`$1` through `$9` substitute arguments without splitting. Here, `project:Release notes` stays one argument. The highest position used determines how many arguments are consumed. Remaining arguments follow the expansion. Use `$$` for a literal dollar. The first word may name another alias but cannot contain a positional argument.

Inspect chained aliases before writing. In this example `finish` includes `--yes` and writes immediately. Built-in names are reserved and loops are rejected.
