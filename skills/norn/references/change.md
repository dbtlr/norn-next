# Confirm with `apply`

CLI prompts at a terminal, otherwise previews. JSON grants no consent. Use `--condition` for guards. Get approval for `--force` and new schema violations.

Save only `report.plan` privately as `plan.json`, preserving key order and number spellings.

```sh
norn apply plan.json --dry-run --format json
```

Only after approval, write that plan.

```sh
norn apply plan.json --yes --format json
```

MCP: call the `action` tool with the same `arguments` and `approval` as `approve`. `vault/approval-refused` wrote nothing: review `error.detail.fresh`.

Then [validate](validate.md) for broken links the preview can miss.
