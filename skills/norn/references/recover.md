# Recover a document write

Read `structuredContent.error` or JSON stderr.

- A refusal leaves targets alone. Review changed plans separately.
- Interrupted (6) wrote part. Inspect `error.detail.landed` and `cause`.
- Unknown (7 or lost reply) can still finish. Inspect files and links. Raw operations may leave no plan. List registrations or tokens.

Preview `error.detail.plan` unchanged: as `plan` in an MCP `preview` of `apply`, or saved privately as `plan.json`:

```sh
norn apply plan.json --dry-run --format json
```

Check `landed` files. Even a resolved plan can redo an edit someone reversed. Confirm approval still holds. Files in `incomplete_link_holders` (MCP `links_unchecked`) may lack warnings. Check the original preview.
