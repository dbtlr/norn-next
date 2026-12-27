---
name: norn
description: Use Norn through MCP or CLI to read, search, validate, edit or repair a Markdown vault, manage registrations or operate its host.
license: MIT
---

Use authorized MCP tools or the CLI. Confirm the vault with `vault_list` (`{}`) or `norn vault list` and replace `notes`. Read narrowly.

```sh
norn get --vault notes projects/plan --col status --format json
```

MCP · `get`

```json
{"vault":{"by":"name","name":"notes"},"target":"projects/plan","columns":[{"col":"field","key":"status"}]}
```

Check MCP `isError`/`structuredContent` or CLI exit and JSON, then `unsatisfied`, advisories, truncation and paging. Read `report.document.fields.value` when known.

MCP `preview` takes a write tool as `action` and its `arguments`. Review every change and warning in `report.review`. After approval call that tool with the same arguments and `approval` as `approve`. Without it writes are immediate, like CLI `--yes`.

CLI: preview with `--dry-run --format json`, review `forecast.links`, `apply` approved `report.plan` unchanged. Check `links` and `incomplete_link_holders`. Lost reply: resend approved MCP calls unchanged, else inspect state.

MCP `help` `{}` lists topics.

- [Find, page, sections](references/read.md)
- [Whole file](references/source.md), [several notes](references/several.md)
- [Filters, columns](references/filters.md)
- [Search, count](references/discover.md)
- Edit [text](references/edit.md) or [fields](references/set.md), then [apply](references/change.md); [by hand](references/operations.md)
- [Create](references/create.md), [creation rules](references/templates.md), [guard matches](references/guard.md)
- [Move, delete](references/files.md)
- [Validate](references/validate.md), [linked types](references/link-types.md)
- [Repair](references/repair.md), [one field or link](references/subject.md)
- [Recover](references/recover.md)
- [Registrations](references/registration.md), [history](references/history.md)
- [Vault upkeep](references/vault.md)
- [Host](references/operator.md), [MCP, tokens](references/connection.md)
- [Install](references/install.md), [transitions](references/transition.md)
- CLI [reports](references/output.md), [exits](references/exits.md), [aliases](references/aliases.md), [shell](references/shell.md)
