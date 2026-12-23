# Write a creation rule

Add rules to `.norn/schema.yaml`:

```yaml
creatable:
  note:
    target: "notes/{{date}}-{{var.title | slug}}.md"
    variables: [title]
    frontmatter_defaults:
      title: "{{var.title | sentencecase}}"
    body: "# {{var.title | titlecase}}\n"
```

Tokens: `{{var.NAME}}` (declared), `{{seq}}` (target file name only),
`{{title}}` (the new file's name; body and defaults only; not
`{{var.title}}`), `{{now}}`, `{{date}}`, `{{time}}`. Schema rule defaults and routes take the
clock tokens and `{{path.NAME}}`.

Filters apply left to right: `slug`, `titlecase`, `sentencecase`, `lower`,
`upper`, `unsep` (`-`, `_` to spaces), `strip_date_prefix`.

`{{date:FORMAT}}`, `{{time:FORMAT}}`: Moment.js formats, in root `locale:`
(else the host's).

In targets and routes, `now`, `time` and formats writing `:`, `/`, `\` or the
offset `Z` (not `[Z]`) need `slug`. A filled value cannot be
empty, `.`, `..`, or hold `/`, `\` or `:`.

Run `norn vault reload` (MCP `vault_reload`), then preview:

```sh
norn new --vault notes --as note --var title=release_plan --dry-run --format json
```

MCP · `new_preview`

```json
{"vault":{"by":"name","name":"notes"},"as":"note","variables":{"title":"release_plan"}}
```

Check the path and content. To write, follow [create](create.md).
