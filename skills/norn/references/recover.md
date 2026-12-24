# Recover a document write

Read `structuredContent.error` or JSON stderr.

- A refusal before publication leaves targets alone. Review changed plans separately.
- Interrupted (6) means partial publication. Inspect `error.detail.landed` and `error.detail.cause`.
- Unknown (7 or lost reply) can still finish. Inspect files and links. Raw operations may leave no plan. List registrations or tokens.

Check what remains of the submitted or `error.detail.plan` with `apply_preview` (`plan`), or save it privately as `plan.json`:

```sh
norn apply plan.json --dry-run --format json
```

Check `report.forecast.landed`. Even a resolved plan can redo an edit someone reversed. Confirm approval still holds. Files in `report.forecast.incomplete_link_holders` may lack warnings. Check the original preview.
