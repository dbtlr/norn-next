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

A rule's `allowed_paths.route`, which `repair` moves a misplaced note by, also
takes `{{frontmatter.FIELD}}` (one plain value) and `{{stem}}` (its current file
name):

```yaml
route: "projects/{{frontmatter.project}}/{{frontmatter.title | slug}}.md"
```

End it in `/` to keep the file name, or in `.md` to set it. The note stays, with a
reason, if a field is unusable, the place is taken or a new file name holds `#`,
`|`, `^`, `[`, `]` or `%%` (`slug` avoids that). Preview the
[repair](repair.md).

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

MCP · `preview`

```json
{"action":"new","arguments":{"vault":{"by":"name","name":"notes"},"as":"note","variables":{"title":"release_plan"}}}
```

Check the path and content. To write, follow [create](create.md).
