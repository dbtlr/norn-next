# Confirm with `apply`

CLI prompts at a terminal, otherwise previews by default. JSON grants no consent. Use `--condition` for guards. Get approval for `--force` and new schema violations.

Save only `report.plan` privately as `plan.json`, preserving key order and number spellings.

```sh
norn apply plan.json --dry-run --format json
```

Only after approval, write that plan.

```sh
norn apply plan.json --yes --format json
```

On MCP pass `structuredContent.report.plan` unchanged as `plan` to `apply_preview` to check or `apply` to write. Review fresh proposals separately.

After `edit` or `set`, [validate](validate.md) for broken links the preview can miss.
