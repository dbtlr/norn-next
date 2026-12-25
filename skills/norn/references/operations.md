# Write operations by hand

A `.yaml` or `.yml` file is YAML. Other files and piped input are JSON; `--input-format json|yaml` overrides. MCP takes JSON.

`operations.yaml`:

```yaml
plan: operations
vault: {by: name, name: notes}
operations:
  # Comments are allowed. `|` keeps line breaks, one at the end.
  - kind: create_document
    fields:
      path: projects/handoff.md
      content: |
        # Handoff

        Call Sam about [[projects/plan]].
```

Preview, then [confirm](change.md) the reviewed plan.

```sh
norn apply operations.yaml --dry-run --format json
```

Save the preview's `report.plan` as `.json`: a resolved plan written as YAML is refused. So are anchors, aliases and tags.

Plans written for Norn 0.48.3 are not read. Write them again as operations.
