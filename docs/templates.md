# Creation templates

A vault schema can say how new documents are made. It does that with
templates: text holding tokens between `{{` and `}}`. `norn new` fills the
tokens when it plans the document. Use `--dry-run` to see the result without
writing it. See
[creating documents](cli.md#create-documents).

```yaml
version: 1
creatable:
  note:
    target: "notes/{{date}}-{{var.title | slug}}.md"
    variables: [title]
    frontmatter_defaults:
      title: "{{var.title | sentencecase}}"
    body: "# {{var.title | titlecase}}\n"
```

```sh
norn --vault notes new --as note --var title=release_plan --dry-run
```

This previews `notes/<today>-release-plan.md`, with the title
`Release plan` and the heading `# Release Plan`.

## Tokens

| Token | Stands for |
| --- | --- |
| `{{var.NAME}}` | A variable the creation rule declares in `variables` |
| `{{seq}}` | The next sequence number |
| `{{title}}` | The new file's name, without its folder and last extension |
| `{{now}}` | The local time when the change is planned, as `2026-10-01T19:00:00+02:00` |
| `{{date}}` | The local day, as `2026-10-01` |
| `{{time}}` | The local hour and minute, as `19:00` |
| `{{path.NAME}}` | The path segment a schema rule's `match.path` captured as `<NAME>` |

A value you supply is used as text. A value holding `{{` is not read as a
template. A template has no way to write a literal `{{`.

## The file name as a title

`{{title}}` is the name of the file Norn creates. Norn fills the target path
first, with its filters and sequence number, then fills the rest. Only the
last extension is dropped, so `notes/v1.2.md` gives `v1.2`. The name keeps its
case and characters.

```yaml
version: 1
creatable:
  task:
    target: "tasks/task-{{seq}}.md"
    variables: [title]
    frontmatter_defaults:
      id: "{{title}}"
      title: "{{var.title}}"
    body: "# {{var.title}}\n\nFile: {{title}}\n"
```

With the title `Spring Launch` and `tasks/task-41.md` as the highest task, the
new file is `tasks/task-42.md`. `{{var.title}}` renders `Spring Launch` and
`{{title}}` renders `task-42`.

The two names differ:

- `{{title}}` is the file name. It needs no entry in `variables`.
- `{{var.title}}` is a variable the rule declares and you supply.
- `title` as a frontmatter field is an ordinary field. It holds what its
  template or your `--set` gives it.

A target cannot hold `{{title}}`, because a file cannot be named after its own
name. In a creation rule's target, use `{{var.title}}`.

## Where tokens may stand

| Template | Tokens it may hold |
| --- | --- |
| Creation rule `target` | `var`, `seq`, `now`, `date`, `time` |
| Creation rule `frontmatter_defaults` strings and `body` | `var`, `title`, `now`, `date`, `time` |
| Inbox `target` | `seq`, `now`, `date`, `time` |
| Schema rule `required` defaults and `allowed_paths.route` | `now`, `date`, `time`, `path` |

Field names are not templates. `{{seq}}` stands at most once, in the file
name of a target. The inbox target must hold it.

A target and a route cannot hold `:`. Use `{{now}}` and `{{time}}` there
only with `slug` among their filters, such as `{{time | slug}}`.

A value filled into a target or a route is checked after all its filters. It
is refused if it is empty, is `.` or `..`, or holds `/`, `\` or `:`.

## Filters

A filter changes a token's value. Write it after a `|`.

| Filter | What it does | Input | Output |
| --- | --- | --- | --- |
| `slug` | Lowercases the words and joins them with `-` | `Élan & Straße!` | `élan-straße` |
| `titlecase` | Reads `-` and `_` as spaces, uppercases the first character of each word and keeps the rest | `the END_of-it` | `The END Of It` |
| `sentencecase` | Applies `unsep`, lowercases all of the text, then uppercases the first character | `the-END of_it` | `The end of it` |
| `lower` | Lowercases all of the text | `Straße API` | `straße api` |
| `upper` | Uppercases all of the text | `straße api` | `STRASSE API` |
| `unsep` | Turns each `-` and `_` into one space, without joining or trimming spaces | `a-b_c` | `a b c` |
| `strip_date_prefix` | Removes one leading `dddd-dd-dd-` of digits, even if it is not a real date | `2026-05-17-my-note` | `my-note` |

`titlecase` also splits on any other whitespace and joins the words with one
space. Case changes follow Unicode, so one character can become several.

## Chain filters

A token can carry several filters. They apply from left to right, so the
order matters. Spaces around a `|` are ignored. Spaces just inside the braces
are not allowed.

| Template | Value of `title` | Result |
| --- | --- | --- |
| `{{var.title \| strip_date_prefix \| titlecase}}` | `2026-05-17-my-note` | `My Note` |
| `{{var.title \| titlecase \| strip_date_prefix}}` | `2026-05-17-my-note` | `2026 05 17 My Note` |

An unknown or empty filter makes the schema invalid. A reload then keeps the
schema already in use.

## Move from older templates

In older Norn releases, `{{title}}` in a creation rule's target or body was the
title you typed. In `frontmatter_defaults` it was already the file name. Now it
is the file name everywhere it is allowed. Where you want the typed title, write
`{{var.title}}` and add `title` to the rule's `variables`.

## Move from `slugify`

Older Norn releases called the slug filter `slugify`. Write `slug` instead.
`slug` keeps letters outside ASCII, so `élan straße` becomes `élan-straße`.
The older filter dropped those letters, and new file names can differ.
