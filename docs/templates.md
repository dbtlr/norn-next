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
| `{{date:FORMAT}}`, `{{time:FORMAT}}` | The same instant, written under a [format](#date-and-time-formats) |
| `{{path.NAME}}` | The path segment a schema rule's `match.path` captured as `<NAME>` |
| `{{frontmatter.NAME}}` | In a [route](#route-misplaced-notes), the value of the misplaced note's field `NAME` |
| `{{stem}}` | In a route, the misplaced note's current file name, without its folder and last extension |

A value you supply is used as text. A value holding `{{` is not read as a
template. A template has no way to write a literal `{{`.

## Date and time formats

Add a format after a `:` to choose how the date and time are written, as in
`{{date:dddd, D MMMM YYYY}}`. Formats are those of Moment.js, which Obsidian
uses. `date` and `time` mean the same here: either takes date and time
elements. `{{now}}` takes no format.

| Element | Writes | Example |
| --- | --- | --- |
| `YYYY`, `YY` | Year | `2026`, `26` |
| `M`, `MM`, `MMM`, `MMMM` | Month | `10`, `10`, `Oct`, `October` |
| `D`, `DD`, `Do` | Day of the month | `1`, `01`, `1st` |
| `ddd`, `dddd` | Weekday | `Thu`, `Thursday` |
| `ww`, `WW` | Week of the year: the locale's, ISO 8601's | `40`, `40` |
| `gggg`, `GGGG` | The year of that week | `2026` |
| `HH`, `h`, `A` | Hour: 24-hour, 12-hour, AM or PM | `19`, `7`, `PM` |
| `mm`, `ss`, `SSS` | Minute, second, millisecond | `00`, `05`, `045` |
| `ZZ`, `Z` | Offset from UTC | `+0200`, `+02:00` |
| `L`, `LL`, `LT` | The locale's date and time styles | `10/01/2026`, `October 1, 2026`, `7:00 PM` |

[Moment's format list](https://momentjs.com/docs/#/displaying/format/) holds
the elements Moment documents. Moment also reads a few it does not list there,
such as `hmm` and `YYYYY`, and so does Norn. `z` and `zz` write nothing. A
letter that is no element stands as written.

Put text in brackets to keep it as it is: `{{date:[Week] WW}}` gives
`Week 40`. A `[` that is never closed is ordinary text. A format ends at the
first `|` outside brackets, where its filters start; write `[|]` for a bar.
`}}` always ends the token, inside brackets too. Spaces in a format are kept,
except those directly before a filter's `|`. An empty format makes the schema
invalid.

A target or a route refuses a format that writes `/`, `\` or `:` itself, or
that holds `Z`, unless `slug` is among its filters. For folders, use separate
tokens: `{{date:YYYY}}/{{date:MM}}`. A localized style such as `L` or `LT` is
checked when the document is made, because the locale decides what it writes.

### Locale

Names, ordinals, week numbers, localized styles and digits depend on the
locale. Name one in the schema with any Moment locale name, such as `en-gb`,
`de` or `pt-br`, in any letter case:

```yaml
version: 1
locale: en-gb
creatable:
  log:
    target: "log/{{date:GGGG}}/{{date:[week]-WW}}.md"
    body: "# {{date:dddd, LL}}\n"
```

`en-US` means `en`. An unknown name makes the schema invalid.

Without `locale`, Norn takes the host's locale name: the first of `LC_ALL`,
`LC_TIME` and `LANG` that is set and not empty, else on macOS the system's
language and region. It then finds that name among Moment's locales, much as
Moment does. A name Moment lacks gives `en`, and so do `C`, `POSIX` and no name
at all. Moment's match can use another script than the host does: `sr_RS` gives
Latin, `uz_UZ` gives Cyrillic and `ku_TR` gives Arabic script. Name `sr-cyrl`,
`uz-latn` or `ku-kmr` in the schema for the other one. Two hosts can create
different names from one schema, so set `locale` for a shared vault. A full
plan that you send back keeps its path and content even if the host's locale
changes before you apply it. A write that carries an
[approval](approvals.md#limits) is planned again, so it is refused with a new
review if the locale changed what the plan holds.

### Move formats from Norn 0.48.3

Formats now follow Moment and the locale. 0.48.3 always wrote English names and
the digits 0 to 9, whatever the host's language. To keep them on every host, set
`locale: en`. Without it, `{{date:MMMM}}` writes `Dezember` on a German host, and
some locales write even `{{date:YYYY-MM-DD}}` in their own digits.

In 0.48.3, `Do` wrote the day followed by `o`; here it writes an ordinal, such as
`23rd`. For the old text, write `D[o]`. `{{now}}` had no seconds or offset; for
the old form, write `{{date:YYYY-MM-DDTHH:mm}}`. Preview each rule that has a
format before you rely on it.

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
| Schema rule `required` defaults | `now`, `date`, `time`, `path` |
| Schema rule `allowed_paths.route` | `now`, `date`, `time`, `path`, `frontmatter`, `stem` |

Where `date` and `time` may stand, so may their formatted forms.

Field names are not templates. `{{seq}}` stands at most once, in the file
name of a target. The inbox target must hold it.

A target and a route cannot hold `:`. Use `{{now}}` and an unformatted
`{{time}}` there only with `slug` among their filters, such as
`{{time | slug}}`. A format such as `{{time:HHmm}}` writes no `:`.

A value filled into a target or a route is checked after all its filters. It
is refused if it is empty, is `.` or `..`, or holds `/`, `\` or `:`.

## Route misplaced notes

A rule's `allowed_paths` says where its notes may stand. Its `route` says where
[`repair`](cli.md#repair-findings) moves one that stands elsewhere:

```yaml
version: 1
rules:
  inbox:
    match: { path: "Inbox/**" }
    allowed_paths:
      paths: ["projects/**"]
      route: "projects/{{frontmatter.project}}/{{frontmatter.title | slug}}.md"
```

`Inbox/Untitled.md`, with `project: Rail` and `title: Spring Launch`, moves to
`projects/Rail/spring-launch.md`. The links to it follow, as for any move.

A route ending in `/` names a folder, and the note keeps its file name:
`projects/{{frontmatter.project}}/` gives `projects/Rail/Untitled.md`. Any other
route names the file and ends in `.md`. Only a misplaced note is moved. A note
that already stands where its rules allow is never renamed.

`{{frontmatter.NAME}}` takes the whole name of a top-level field, as the note
writes it: `{{frontmatter.Due Date}}`. A name holding `|` or a brace cannot be
used. The field's value is one text, date, number or boolean. A date is used as
written and a boolean is `true` or `false`. A number is written in plain decimal
form: `1.50` gives `1.5`. One written with a fraction or an exponent keeps at
least one decimal, so `2.00` gives `2.0` and `1e3` gives `1000.0`. An integer too
large for a signed 64-bit number is rounded. Quote a value to keep its text.

The note stays where it is, with the reason, when:

- the field is missing, empty, a list, a map or a link, or is declared `link`
- the value [cannot stand in a path](#where-tokens-may-stand), or makes a name
  longer than 255 bytes
- the new file name holds `#`, `|`, `^`, `[`, `]` or `%%`, or starts or ends with
  a space, so a wikilink may not reach it. `| slug` avoids this. A name the note
  already has is kept. A folder's name is not checked: `[[note]]` still works,
  but a link that spells out such a folder breaks, and the preview warns of it
- the filled path is excluded from the vault
- the route uses `frontmatter` or `stem`, or names the file, and the filled path
  is outside the rule's own `allowed_paths`
- the rule's `match.path` can bind a capture the route uses in more than one way
- a folder on the way cannot be listed, so what stands there is unknown
- a file already stands there, or an earlier note of the same repair takes it
- two rules route the note to different places
- another rule does not allow the note there, or its rules would require a field
  the note lacks or find something else wrong with it
- the move would respell a link in the frontmatter that a rule judges: a link to
  the note, or a relative link of its own that would then break a rule. When the
  route keeps the file name, a bare link to a note at the top of the vault, such
  as `[[note]]`, changes only if another note has the same name, and keeps the
  note in place only if the new text would break a rule

The route reads the note as it stands before the repair. If the same repair
changes a field so that any of the note's routes would lead elsewhere, it makes
that change and leaves the note. The next repair routes the note by the new
value. Where the field's fix is possible only at the destination, nothing changes
and repairing again does not help. The reason says so: correct the field first.

A preview shows the exact move. If the note changes before you apply it, the plan
is refused and nothing is written.

### Move from `to_directory` and `to_path`

Norn 0.48.3 moved notes with a `move_document` repair action. Write its
destination as the `route` of the rule that says where the notes belong:

| 0.48.3 | `route` |
| --- | --- |
| `to_directory: "projects/{frontmatter.project}"` | `"projects/{{frontmatter.project}}/"` |
| `to_path: "projects/{frontmatter.project}/{stem}.md"` | `"projects/{{frontmatter.project}}/{{stem}}.md"` |
| `to_path: "archive/{filename}"` | `"archive/"` |

Double the braces, and end a folder in `/`. Single braces are ordinary text here,
so `{stem}` would name a file `{stem}`.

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

An earlier Norn build that reads `.norn/schema.yaml` but not these filters,
formats, `{{title}}`, `{{stem}}`, `{{frontmatter.NAME}}`, a route that names a
file or the `locale` key refuses a schema that uses them, and
changes nothing. Remove them from the schema before you go back to such a build.
Norn 0.48.3 reads `.norn/config.yaml` instead, so this schema has no effect there.

## Move from older templates

In older Norn releases, `{{title}}` in a creation rule's target or body was the
title you typed. In `frontmatter_defaults` it was already the file name. Now it
is the file name everywhere it is allowed. Where you want the typed title, write
`{{var.title}}` and add `title` to the rule's `variables`.

## Move from `slugify`

Older Norn releases called the slug filter `slugify`. Write `slug` instead.
`slug` keeps letters outside ASCII, so `élan straße` becomes `élan-straße`.
The older filter dropped those letters, and new file names can differ.
