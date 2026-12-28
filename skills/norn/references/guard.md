# Require which notes match

Use this when a write depends on other notes, such as “only this note has id T-41”. A `content_hash` guards one known file. It cannot see a second note claiming the id.

Name every note you expect. `[]` means none yet.

```sh
norn set --vault notes projects/plan.md --set status=done --condition '{"condition":"match_set","match":{"by":"stem","stem":"plan"},"expected":["projects/plan.md"]}' --dry-run --format json
```

MCP · `preview`

```json
{"action":"set","arguments":{"vault":{"by":"name","name":"notes"},"path":"projects/plan.md","changes":[{"change":"set","field":"status","value":"done"}],"conditions":[{"condition":"match_set","match":{"by":"stem","stem":"plan"},"expected":["projects/plan.md"]}]}}
```

`match` is one of:

- `{"by":"fields","eq":[{"key":"id","value":"T-41"}]}`: notes with all these values, as the `eq` filter reads them.
- `{"by":"stem","stem":"T-41"}`: notes with this filename, without `.md`, in any folder and letter case.
- `{"by":"created_stem"}`: the name this `new` takes, `{{seq}}` filled. In an `apply` plan, `"operation":ID` names a create by its `id`.

The set is judged before the plan writes, so leave out notes the plan creates. One condition guards the whole plan. Preview and write both check it. Then [confirm](change.md).

On `vault/plan-refused`, also inside `vault/approval-refused` as `error.detail.fresh.refusal`, read `detail.checks`:

- `match_set_differs`: `missing` and `unexpected` list the first paths beside a true `total`. Read those notes and decide again. Do not just copy `found` into `expected`.
- `match_set_unknown`: read `detail`. Fix a misspelled field, the notes it names or a root that takes no new file. Send the plan again if files changed or Norn did not receive every change in 5 seconds. A large polled vault can refuse every time.

Resend an interrupted plan unchanged. Its own landed changes still count as expected.

A note saved and closed before the write is sent is always counted. One saved after the last check, or just before it, can be missed. So can one the system does not report, such as another machine’s save to a shared folder without polling.

A `fields` match is refused while any note’s fields are unknown: an unreadable note or folder, broken frontmatter or a file that is not UTF-8. A broken note under `paths.validation_exempt` does not refuse it and can hide a match. An unreadable note still matches by name. An unreadable folder also refuses a filename match.
