# Norn CLI output standard

How `norn` prints a result. This document defines the output formats every
data-returning command takes, the parts a human rendering is composed from,
and the rendering of each command. A command's human output is built only from
the parts in [Primitives](#primitives). The [CLI guide](cli.md) says what each
command does; this document says what its answer looks like.

Two layers have different promises:

| Layer | What it is | Promise |
|---|---|---|
| Format contract | The names `--format` takes, which one is the default, and the shape of `json` and `jsonl`. | Stable. Scripts and agents rely on it. |
| Layout | Labels, alignment, glyphs, colour and wording of `records` and `table`. | Not stable. It can change in any release, so a script never parses it. |

## Principles

1. **Tables do not scale for Markdown documents.** A document has long paths,
   long values and a different set of fields from its neighbour. A grid
   truncates, wraps or scrolls them. A record gives each value its own line, so
   the default human format is `records`.
2. **Colour is decoration, never information.** A glyph, a word or a position
   carries every distinction that a colour carries. Output with `NO_COLOR`, or
   off a terminal, loses nothing but polish.
3. **The machine formats carry no style.** `json` and `jsonl` never hold an
   escape sequence, on a terminal or off one.
4. **Every format carries the same information.** A format changes the
   presentation and never the content. A fact that `json` holds and `records`
   omits is a defect, and so is the reverse. This covers continuation cursors,
   warnings and unsatisfied parts.
5. **One blank line separates two parts, never two.**
6. **A record set states its size.** It ends with a count line.
7. **Quiet by default.** No banner and no celebration. The result is the
   output.
8. **A label is the JSON key of the value it shows**, as Loom's record view
   prints it, so a reader can go from a line to the field a script reads.
   Sentences, such as a status line or a warning, are in sentence case.

## Formats

Every command that returns data takes `--format`. A command that returns none,
such as `cat` or `mcp`, has no `--format`.

| Format | For | Taken by |
|---|---|---|
| `records` | People. The default at a terminal and in a pipe. | Every data-returning command. |
| `table` | People who ask for a grid of comparable rows. | Row-set commands only: `find`, `search`, `get`, `count`, `validate`, `describe`, `vault list` and `token list`. |
| `json` | Programs: one JSON value. | Every data-returning command. |
| `jsonl` | Programs: one JSON value per line. | Every data-returning command. |

- **`records` is the default wherever stdout goes.** A pipe gets the same
  human text as a terminal, without colour. A script asks for `json` or
  `jsonl`.
- **There is no `paths` format.** A script that wants paths reads them from
  `--format jsonl`.
- **`table` is never a default.** It prints the rows of an answer as a grid,
  one column per field, and is offered only by a command whose answer can be
  a set of comparable rows.
- **A format that a command does not take is refused** with exit 2 and the
  list of formats it takes. Nothing falls back silently.
- The shapes of `json` and `jsonl` are in the [CLI guide](cli.md). `jsonl`
  writes each row of a page as `{"type":"row","row":…}` and then one
  `{"type":"meta","meta":…}` line.

## Colour

Colour comes from six tokens. `norn` installs this mapping as its theme, and
every rendering names a token, never a colour.

| Token | Used for | 256-colour | 16-colour |
|---|---|---|---|
| `primary` | Values. The terminal's own foreground. | none | none |
| `dim` | Labels, leaders, section headers, the count line. | 244 | bright black |
| `highlight` | The one value on a line worth the eye: a record's identifier, a tally's count. | 67 | bright blue |
| `success` | A passing mark. | 108 | green |
| `warning` | A warning mark, a changed line. | 178 | yellow |
| `error` | An error mark, a removed line. | 167 | red |

- Colour is on when stdout is a terminal and `NO_COLOR` is unset. `json` and
  `jsonl` are never coloured.
- Foreground only. No background, underline or inverse.
- A severity colour is never decoration. Green means that something passed.

## Glyphs

| Glyph | Meaning | Token |
|---|---|---|
| `✔` | pass | `success` |
| `⚠` | warning | `warning` |
| `✘` | error | `error` |
| `+` | added | `success` |
| `~` | changed | `warning` |
| `-` | removed | `error` |
| `→` | becomes | `dim` |
| `·` | tally leader | `dim` |

No other glyph, no emoji and no box drawing appears in `records`. Each of
`✔`, `⚠` and `✘` stands beside a word or a count, so a terminal that cannot
draw it loses nothing.

## Primitives

Loom's views print the record block, the count line and the section header.
Norn uses them as Loom prints them and does not restyle them. Where this
document and Loom's view differ, Loom's view stands, and this document is
corrected. The tally rows, the severity tally and the change lines are Norn's
own, built in `norn-console`.

### Record block

One object. Each field is a line: the label, padded to the widest label of the
record and `dim`, two spaces, then the value.

```text
path    tasks/write-docs.md
status  "backlog"
due     "2027-01-10"
```

- The identifier's value is `highlight`. Every other value is `primary`. A
  record has one identifier: the field that names it, such as `path`.
- A value with several lines continues under the value column. At a terminal a
  long value wraps there too.
- A field with nothing to show keeps its line, with an empty value.
- A value supplied as data is printed with its control characters quoted, so
  no value can move the cursor or forge a line.
- A label is the JSON key of its value. The record blocks of the
  [installation commands](#installation-commands) are older than this rule
  and keep their sentence-case labels.

### Record set

A set of rows: one record block per row, in the order of the answer.

```text
path    projects/plan.md
status  "active"

path    tasks/write-docs.md
status  "backlog"

2 records
```

- One blank line separates two records. There is no rule line.
- The count line follows the last record after a blank line: `2 records`,
  `1 record`. It is `dim`. An empty set prints `0 records` alone.
- The count is the number of rows printed, which is one page. A page that has
  a successor says so in a [message line](#message-lines) after the count.
- Rows of one shape share their labels, so their value columns align. Rows of
  different shapes, such as the facets of `describe`, each align alone.

### Section header

A line of `dim` text at column 0 that names the part under it. It follows a
blank line unless it is the first line.

```text
Fields:
due     "2027-01-15"
status  "active"
```

### Tally rows

A grouped count: a header, then one row for each group.

```text
  by status
    (missing)  ··········  3
    "draft"    ··········  2
    "active"   ··········  1
```

- The header is `dim`, at two spaces.
- A row is at four spaces: the label, `dim` and padded to the widest label,
  two spaces, a leader of ten `·`, two spaces, then the count, `highlight`
  and right-aligned to the widest count.
- A group with several keys joins their values with ` · `.

### Severity tally

A classification: one line for each class that has members.

```text
  ⚠  2 warnings
  ✘  3 errors
```

- Two spaces, the glyph in its token, two spaces, the count right-aligned to
  the widest count, one space, then the noun. The text after the glyph is
  `primary`.
- The order is pass, warning, error.
- A class with no member has no line. When no class has a member, one `✔`
  line says so: `  ✔  0 findings`.

### Change lines

A plan, a preview or the outcome of a write: one line for each change.

```text
  ~ move document     projects/plan.md      →  projects/release-plan.md
  ~ rewrite wikilink  notes/welcome.md         "plan" → "release-plan"
  + create document   projects/handoff.md      "# Handoff\n"
  - delete document   projects/roadmap.md

4 changes
```

- Two spaces, the marker in its token, one space, the action padded to the
  widest action, two spaces, the target padded to the widest target, then the
  detail.
- When the detail is where the target goes, `→` stands in the three columns
  before it. Every other detail starts in the same column, after three spaces.
  A before and after inside one detail is written `before → after`.
- A line that describes no change, such as an unchanged file, has a space in
  place of the marker.
- At a terminal, a line wider than the terminal moves its detail to the next
  line at four spaces.
- A preview ends with a count line: a blank line, then `4 changes` or
  `1 change`, `dim`. The outcome of a write has none.

### Message lines

A sentence at column 0, in sentence case. These are the only prose in a
rendering.

| Line | Example |
|---|---|
| Status | `Preview for notes. Nothing written.` |
| Continuation | `More rows. Continue with --cursor 'eyJ…'` |
| Unsatisfied part | `Unsatisfied: Unknown field "nosuch". Check its spelling.` |
| Warning | `Warning: forced schema violation. …` |
| Verdict | `Verdict: no matching errors.` |
| Next step | `Next: have your agent turn the schema's commented hints into declarations.` |

A status line leads. Continuation, unsatisfied, warning and next-step lines
follow the data, in that order.

## Commands

Each rendering below is the `records` form off a terminal. At a terminal the
same lines are coloured as [Primitives](#primitives) says.

### find

A record set. The identifier is `path`. Each requested column adds a field
under the name it was asked by.

```text
path    projects/plan.md
status  "active"
due     "2027-01-15"

path    tasks/write-docs.md
status  "backlog"
due     "2027-01-10"

2 records
More rows. Continue with --cursor 'eyJ…'
```

- A field the document lacks prints `(absent)`, and one that cannot be read
  prints `(unknown: REASON)`.
- A nested collection prints its size: `3`, or `2 of 5` when the row was cut.
  A body prints its size in bytes.
- No matching document prints `0 records`.
- `--format table` prints one row per document and one column per field.

### search

A record set. The identifier is `path`. `score` follows it, then
`explanation` with `--explain`, then the requested columns. A line that names
the ranking follows the count.

```text
path   tasks/write-docs.md
score  0.0000023163504172997798

path   tasks/fix-bug.md
score  0.0000022385634886703717

2 records
Ranked by lexical.
```

### get

One document is one record block. Its frontmatter follows under `Fields:`, as
a record block with one field per key, and its text under `Body:`.

```text
path      projects/plan.md
links     3
headings  3
blocks    1
tags      release, planning
findings  1

Fields:
due     "2027-01-15"
status  "active"
tags    ["release", "planning"]
type    "project"

Body:
# Release plan
```

- Several targets print one such block each, with `target` as the first field
  and the identifier, and one blank line between two documents.
- A section or a block prints `section` or `block` as a field and its text
  under `Body:`.
- `--collection` prints a record set under a section header that names the
  collection and the document. The fields are the item's keys.

```text
Links of projects/plan.md:
target  roadmap
family  wikilink
anchor
span    9

target  welcome
family  wikilink
anchor  {"kind":"heading","text":"Start here"}
span    10

2 records
```

### count

- Without `--by`, one status line: `8 documents matched.`
- With `--by`, tally rows under `by KEYS`. A page with no group prints
  `No groups on this page.`

```text
  by type, status
    "task" · "backlog"     ··········  1
    "task" · "done"        ··········  1
    "project" · "active"   ··········  1
```

- With `--summary`, the status line, then tally rows for each key. A line
  under a key's rows says how many more groups it has, and a date key's range.

```text
8 documents matched.

  by status
    (missing)          ··········  3
    (no usable value)  ··········  0
    "draft"            ··········  2

  by due
    (missing)          ··········  6
    (no usable value)  ··········  0
    "2027-01-10"       ··········  1
Earliest "2027-01-10". Latest "2027-01-15".
```

### validate

Findings are a record set. `severity` holds the glyph and the word, and the
identifier is `kind`. The verdict covers every page, not only the one shown.

```text
severity  ⚠ warning
kind      link/broken
path      projects/plan.md
target    "missing-note"
message   the link names no document

1 record
Verdict: no matching errors.
```

`--summary` is a severity tally, then tally rows for each severity that has
findings.

```text
  ⚠  2 warnings
  ✘  3 errors

  warnings by kind
    field/required-missing  ··········  1
    link/broken             ··········  1

  errors by kind
    field/required-missing   ··········  2
    field/wrong-target-type  ··········  1
Verdict: at least one matching error was found.
```

### describe

A record set. The identifier is `facet`. The second field is the facet's name,
under the key that holds it (`key`, `name`, `pattern`, `target` or `path`).
Every other key of the facet is a field, its value as compact JSON.

```text
facet       declared_field
key         due
field_type  date

facet     rule
name      meeting
severity  warning
match     {"frontmatter":{"type":["meeting"]}}
required  {"date":null}

2 records
```

### Vault commands

`vault list` is a record set of registrations. The identifier is `name`.

```text
name    notes
root    /home/sam/notes
schema  (in-vault default)
watch   native

1 record
```

`vault register`, `vault set`, `vault resolve` and `vault status --vault NAME`
print a status line where they have one, then the registration as one record
block with the same labels. `vault status` adds the vault's state and one
field for each thing the host holds for it.

```text
Registered "notes".
name    notes
root    /home/sam/notes
schema  (in-vault default)
watch   native
state   unattached
```

`vault status` without a vault is tally rows. Its header holds the total.

```text
  2 vaults by state
    ready       ··········  1
    warming     ··········  0
    untrusted   ··········  0
    parked      ··········  0
    unattached  ··········  1
```

`vault reload`, `vault rebuild`, `vault unregister` and `vault migrate` answer
with status lines. `vault migrate` shows its plan as [change
lines](#change-lines).

### Previews and writes

`new`, `set`, `edit`, `move`, `delete`, `rewrite-wikilink`, `repair`, `apply`
and `init` share one rendering. A preview is a status line, change lines and
their count.

```text
Preview for notes. Nothing written.

  + create folder      work
  - remove folder      tasks
  ~ move document      tasks/fix-bug.md     →  work/fix-bug.md
  ~ rewrite wikilink   notes/welcome.md        "fix-bug" → "work/fix-bug"

4 changes
```

| Change | Marker | Action | Target | Detail |
|---|---|---|---|---|
| Set a field | `~` | `set field` | the document | `FIELD: VALUE` |
| Remove a field | `-` | `remove field` | the document | `FIELD` |
| Rename a field | `~` | `rename field` | the document | `FIELD → NEW` |
| Add a list item | `+` | `append value` | the document | `FIELD: VALUE` |
| Remove a list item | `-` | `remove value` | the document | `FIELD: VALUE` |
| Create a document | `+` | `create document` | its path | its text |
| Create by rule or inbox | `+` | `create by rule`, `create in inbox` | the rule | |
| Move | `~` | `move document`, `move folder` | the source | `→` the destination |
| Delete | `-` | `delete document` | its path | what happens to backlinks |
| Rewrite a link, anchor or tag | `~` | `rewrite wikilink`, `rewrite Markdown link`, `rewrite link`, the same with `anchor`, `rewrite tag` | the document that holds it | `FROM → TO` |
| Retarget wikilinks | `~` | `retarget wikilinks` | the old target | `→` the new target |
| Replace text | `~` | `replace text`, `replace body`, `replace section` | the document | the text |
| Add text | `+` | `append to section`, `insert before heading`, `insert after heading` | the document | the heading and the text |
| Delete a section | `-` | `delete section` | the document | the heading |
| Write a control file | `~` | `write control file` | the file | its text |
| A folder the change makes or removes | `+`, `-` | `create folder`, `remove folder` | the folder | |

A text in a detail is one JSON string, so a line break is `\n`.

The outcome of a write is a status line, a change line for each file with what
became of it, and the audit record.

```text
Applied to notes.

  ~ changed    notes/welcome.md
  + created    projects/long-view.md
    unchanged  projects/plan.md
  - deleted    projects/roadmap.md

Audit record f32d01342a3550002720178642b995cc
```

A repair adds the findings it left alone, as a record set under a section
header, and its advisories as message lines.

### audit

`audit` is a record set of entries, newest first. The identifier is `record`.
`targets` holds one line for each file.

```text
record   f32d01342a3550002720178642b995cc
started  2026-12-29T05:30:59.781Z
outcome  complete
command  move
targets  edit notes/welcome.md
         move projects/roadmap.md → projects/long-view.md
         edit projects/plan.md

1 record
```

- A mark, such as a gap in the history, is a record whose first field is
  `mark`.
- `--record` adds every field the record holds.
- A vault with no history prints one status line and no count.

`audit archives` is a record set. The identifier is `history`.

```text
history     fb1ca1cdb68ff4c99f2a294a3e05245c
last vault  "empty"
root        /home/sam/empty
records     1
from        2026-12-29 05:31:01 UTC
to          2026-12-29 05:31:01 UTC
kept        forever

1 record
```

### token

`token list` is a record set. The identifier is `label`. `token add` and
`token revoke` answer with status lines.

```text
label    default
created  2026-12-29 05:30:29 UTC

1 record
```

### Installation commands

`doctor`, `serve --check`, `install`, `self-update`, `service` and `--version`
each print one record block under a section header or after a status line.
`doctor` and `serve --check` add the registry: `doctor` as tally rows of the
vaults by state, and `serve --check` as a record set of registrations whose
identifier is `name`.

```text
Installation
Config directory  /home/sam/.config/norn (present)
Token file        present, holding a token to connect with
Host log          /home/sam/.local/state/norn/serve.log
Endpoint          127.0.0.1:28472 answers: a verified host

Registry
  1 vault by state
    ready       ··········  1
    warming     ··········  0
    untrusted   ··········  0
    parked      ··········  0
    unattached  ··········  0
Registry: sound
```

## Add a command

1. **Name the unit.** A document, a finding, a registration, a change. It
   names the JSON array and the identifier of its record.
2. **Compose from the primitives.** A set of things is a record set. A
   grouped count is tally rows. A classification is a severity tally. A
   mutation is change lines. One object is a record block. If none fits, change
   this document before inventing a line.
3. **Register `records`, `json` and `jsonl`.** Add `table` only when the
   answer is a set of comparable rows that a grid serves.
4. **Carry everything.** Show the cursor, each warning and each unsatisfied
   part that the JSON form holds.
5. **Read it with `NO_COLOR=1` and in a pipe.** If a distinction is lost, the
   layout is wrong.

## Not allowed

- A grid, a rule line or box drawing in `records`.
- A second blank line in a row.
- A progress bar or a spinner in a result. Progress goes to stderr, at a
  terminal only.
- Colour in `json` or `jsonl`.
- A glyph outside [Glyphs](#glyphs).
- An indent deeper than four spaces.
- A distinction that only colour carries.
