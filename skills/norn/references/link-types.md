# Check the type of linked notes

A rule in `.norn/schema.yaml` can say which `type` a note must have when a frontmatter field links to it:

```yaml
rules:
  task:
    match: { frontmatter: { type: task } }
    target_type: { project: project, parent: [phase, initiative] }
```

Names match exactly, case included. Every wikilink in the field is checked, declared or not. Rules that share a field must all allow the type. Edit an existing schema in place: keep its other rules.

After approval run `norn vault reload` (MCP `vault_reload`), then list the findings:

```sh
norn validate --vault notes --kind field/wrong-target-type --format json
```

MCP · `validate`

```json
{"vault":{"by":"name","name":"notes"},"predicates":[],"kinds":["field/wrong-target-type"],"summary":false}
```

Each row stands on the note holding the link. `target` is the field, `value` the type found (null when the note has none), `head` the linked note, `target_type.link` the link and `target_type.allowed` the types allowed.

Broken or ambiguous links, files that are not notes, unreadable notes and exempt notes are not checked. No write is refused and `repair` skips these findings. Ask whether to change the link or the linked note’s `type`, then use [fields](set.md).
