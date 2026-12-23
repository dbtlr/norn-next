---
name: norn
description: Use Norn through MCP or CLI to read, search, validate, edit or repair a Markdown vault, manage registrations or operate the Norn host.
license: MIT
---

# Norn

Use authorized MCP tools or the CLI. Confirm the vault and replace `notes` using `vault_list` (`{}`) or `norn vault list`. Read narrowly.

```sh
norn get --vault notes projects/plan --col status --format json
```

MCP · `get`

```json
{"vault":{"by":"name","name":"notes"},"target":"projects/plan","columns":[{"col":"field","key":"status"}]}
```

Check MCP `isError` and `structuredContent` or CLI exit and JSON. Read `report.document.fields.value` when known. Check `unsatisfied`, advisories, truncation and pagination first.

Preview with MCP `_preview` tools (omit `mode`) or CLI `--dry-run --format json`. Direct operations like MCP `repair` or CLI `set --yes` replan and write immediately.

Review paths and `report.forecast.links` warnings. After approval submit the exact document plan (`report.plan`) to `apply`. MCP control files use `expected`. Check `report.targets`, `report.links` and `incomplete_link_holders`. After a lost reply inspect actual state. Never retry blindly.

MCP `help` with `{}` lists topics to pass as `topic`.

## Open only the guide needed

- [Find, page or read sections](references/read.md)
- [Whole file](references/source.md)
- [Several notes](references/several.md)
- [Filters and columns](references/filters.md)
- [Search, count and rules](references/discover.md)
- Edit [text](references/edit.md) or [fields](references/set.md), then [apply](references/change.md)
- [Create notes](references/create.md)
- [Move, delete or retarget](references/files.md)
- [Validate links and fields](references/validate.md)
- [Repair findings](references/repair.md)
- [Recover writes](references/recover.md)
- [Registrations](references/registration.md)
- [Setup, migration, status, reload and rebuild](references/vault.md)
- [Host and services](references/operator.md)
- [MCP connections and tokens](references/connection.md)
- [Install or update](references/install.md)
- [Version transitions](references/transition.md)
- [CLI reports](references/output.md)
- [Exit codes](references/exits.md)
- [Aliases](references/aliases.md)
- [Completions and manual](references/shell.md)
