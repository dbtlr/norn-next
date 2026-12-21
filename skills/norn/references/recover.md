# Recover a document write

Read `structuredContent.error` or CLI JSON stderr.

- A refusal before publication leaves targets alone. Review changed plans separately.
- Interrupted (6) means partial publication. Inspect `error.detail.landed` and `error.detail.cause`.
- Unknown (7 or lost reply) can still finish. Inspect files and links. Raw operations may leave no plan. Check registration or token changes by listing them.

Recover the submitted plan or `error.detail.plan` if available. Check remaining work with `apply_preview` using `plan`, or save the plan privately as `plan.json` and run

```sh
norn apply plan.json --dry-run --format json
```

Check `report.forecast.landed`. Even a resolved plan can redo an edit someone reversed. Confirm approval still holds before continuing. Files in `report.forecast.incomplete_link_holders` may lack warnings. Check the original preview.
