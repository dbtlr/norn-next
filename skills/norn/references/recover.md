# Recover a document write

Read `structuredContent.error` or JSON stderr.

- Approved MCP call resent: `already_applied`: the first landed. Before approving `fresh`, which can repeat the edit, inspect the files `error.detail.earlier` or your request names.
- Other lost replies (7) can still finish. Inspect files and links.
- Interrupted (6) wrote part. Inspect `error.detail.landed` and `cause`.

Preview `error.detail.plan` unchanged: as `plan` in an MCP `preview` of `apply`, or saved privately as `plan.json`:

```sh
norn apply plan.json --dry-run --format json
```

A plan can redo an edit someone reversed. Confirm approval. Files in `incomplete_link_holders` (MCP `links_unchecked`) may lack warnings.
