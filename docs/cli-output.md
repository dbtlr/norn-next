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
   carries every distinction that a colour carries. Output without colour
   loses nothing but polish.
3. **The machine formats carry no style.** `json` and `jsonl` never hold an
   escape sequence, on a terminal or off one.
4. **`records` carries every fact that `json` holds.** A format changes the
   presentation and never the content. Where `json` lists items, `records`
   lists them too and never prints only their number. The continuation
   cursor, each warning and each unsatisfied part are facts.
   [What records leaves out](#what-records-leaves-out) is a closed list, and
   anything else that `json` holds and `records` omits is a defect.
5. **One blank line separates two parts, never two.** A document's own text
   keeps its blank lines wherever it is printed: under `Body:`, as the value
   of `body`, and as stored text in `audit --record`.
6. **A record set states its size.** It ends with a count line.
7. **Quiet by default.** No banner and no celebration. The result is the
   output.
8. **A label is the JSON key of the value it shows**, as Loom's record view
   prints it, so a reader can go from a line to the field a script reads.
   Sentences, such as a status line or a warning, are in sentence case.
9. **Text from a vault, a path or a caller cannot act on the terminal.** It
   is printed with its control characters quoted wherever it stands: in a
   value, a label, a header, a target or a message line. Text under `Body:`,
   and any other value of several lines, keeps its line breaks and tabs and
   has every other control character quoted.

### What records leaves out

- The read's `epoch` and `generation`.
- A finding's `id`, `generation` and `rule_set`, and the `rule_sets` list.
  The `id` identifies the stored row in that snapshot. A recheck can give
  the same issue a different ID.
- The read's trust state. `vault status` shows the vault's state.
- A span's `byte_offset`. Its line and column are shown.
- In a plan: the file hashes of its transitions, the conditions it must
  meet, the root identity, and a preview's approval, which the command line
  carries itself. A repair shows its planning conditions.
- In the outcome of a write: the plan's operations, the rewrites they cause
  and its notes. The preview shows them, and `audit --record` shows what
  changed in each file.
- The hash and byte length of a finding's value that is shown whole. A cut
  value shows both.
- The finding kind and the rules of a forced schema violation. `validate`
  shows them once the change is written.
- The line breaks that end a body or a template, where the text is a field's
  value.
- The fingerprints in a `vault reload` answer. `vault status` shows those that
  are active.
- In `self-update`, how many releases the search listed and how many manifests
  it fetched.
- Inside a document's record, the keys of a collection item beyond the ones
  that identify it. `get --collection` shows every key of each item.
- In the `audit` list: when a record ended, its position, a file's hashes
  and stored text, the build, the root identity and the audit detail.
  `audit --record` shows them. The ID of the history that was read is shown
  by `vault status`.

## Formats

A command that declares a result takes `--format`. A command that declares
none has no `--format`: `cat`, `audit export`, `completions` and `manpage`
write text for another program or a file, and `mcp` serves a protocol.
`serve` takes `--format` for its `--check` and `--prepare` reports.

| Format | For | Taken by |
|---|---|---|
| `records` | People. The default at a terminal and in a pipe. | Every command that takes `--format`. |
| `table` | People who ask for a grid of comparable rows. | `find`, `search`, `get`, `count`, `validate`, `describe`, `vault list` and `token list`. |
| `json` | Programs: one JSON value. | Every command that takes `--format`. |
| `jsonl` | Programs: one JSON value per line. | Every command that takes `--format`. |

- **`records` is the default wherever stdout goes.** A pipe gets the same
  human text as a terminal. A script asks for `json` or `jsonl`.
- **There is no `paths` format.** A script that wants paths reads them from
  `--format jsonl`.
- **`table` is never a default.** It is offered only by a command whose
  answer can be a set of comparable rows. Each row set in the answer is a
  grid with one column per field, and the rest of the answer is the text
  around it: `get` prints a document's metadata as a record block, its
  frontmatter or a collection as a grid and its body as text; `count --by`
  and each key of `count --summary` is a grid; `validate --summary` is a grid
  of kind, severity and count. A grid has no count line, and message lines
  follow it. A grid shows selected columns, so principle 4 does not bind it.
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
| `primary` | Values and sentences. The terminal's own foreground. | none | none |
| `dim` | Labels, leaders, section headers, the count line, the header of a grid. | 244 | bright black |
| `highlight` | The one value worth the eye: a record's identifier, a tally's count. | 67 | bright blue |
| `success` | The pass glyph and the `+` marker. | 108 | green |
| `warning` | The warning glyph, the `~` marker and the severity word `warning` in a record. | 178 | yellow |
| `error` | The error glyph, the `-` marker and the severity word `error` in a record. | 167 | red |

- A severity token colours its glyph, its marker, or the severity word in a
  record. The rest of the line keeps its own token.
- Colour follows Loom's policy: on at a terminal that supports it unless
  `NO_COLOR` has a value, and on in a pipe too when `FORCE_COLOR` has a
  value. `json` and `jsonl` are never coloured.
- Foreground only. No background, underline or inverse. Bold appears only on
  the header of tally rows.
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
| `·` | tally leader, and the separator between the values of a group with several keys | `dim` |

No other glyph, no emoji and no box drawing appears in `records`. Each of
`✔`, `⚠` and `✘` stands beside a word or a count, so a terminal that cannot
draw it loses nothing. On a terminal that Loom knows cannot draw a glyph, Loom
prints its substitute, such as `‼` for `⚠`.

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

- **Identifier.** A record of a thing has one identifier, the field that
  names it, such as `path`. Its value is `highlight`. Every other value is
  `primary`, which is the terminal's own foreground. A record that lists properties, such as the block under
  `Fields:` or an installation block, has no identifier and highlights
  nothing.
- **Labels.** A label is the JSON key when the line shows that key's value.
  A value that Norn translates or composes from several keys takes a plain
  lowercase word, such as `watch` or `kept`. The record blocks of the
  [installation commands](#installation-commands) label every line with a
  plain lowercase word or phrase, including a line that shows one key's
  value: `data_directory` is labelled `data directory`. A name that is
  written in capitals keeps them, as `SHA-256` does.
- **Several lines.** A value with several lines continues under the value
  column, and at a terminal a long value wraps there too. Loom indents the
  later lines at a terminal only, so off a terminal Norn indents them before
  it hands the value to Loom: a line at column 0 would read as a field of its
  own. This is the one thing Norn adds to the record block.
- **Rows stay in ASCII where their data is.** A row of a record set marks a
  severity by its word and not its glyph, and the `audit` list writes a move
  as `->`. Loom's last pass over a page is many times slower once the page
  holds one character outside ASCII, so a glyph in every row would cost a
  page of a thousand rows more than the grid it replaces. A resolved link in
  `find`, `search` and `get` is the exception: it is written with `→`, so a
  page of links is not ASCII.
- **Nothing to show.** A key whose value is null has no line. A value that is
  empty text keeps its line: off a terminal the padded label and the gap
  remain, and at a terminal the line ends at the label.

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
    "active"   ··········  1
    "draft"    ··········  2
```

- The header is `dim` and bold, at two spaces.
- A row is at four spaces: the label, `dim` and padded to the widest label,
  two spaces, a leader of ten `·`, two spaces, then the count, `highlight`
  and right-aligned to the widest count.
- Padding is computed for each tally alone. A label wider than 48 columns
  prints whole and pushes out its own row only.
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

A plan of changes to files, folders or control files, or the outcome of a
write: one line for each change.

```text
  ~ move document     projects/plan.md      →  projects/release-plan.md
  ~ rewrite wikilink  notes/welcome.md         "plan" → "release-plan"
  + create document   projects/handoff.md      "# Handoff\n"
  - delete document   projects/roadmap.md

4 changes
```

- **The line.** Two spaces, the marker in its token, one space, the action
  padded to the widest action, two spaces, the target padded to the widest
  target, three spaces, then `→` and two spaces when the detail is where the
  target goes, or three spaces when it is not, then the detail. A line with
  no detail ends at its target. The action, the target and the detail are
  `primary`. A before and after inside one detail is written
  `before → after`.
- **Names and values.** A path, a folder and a field name are printed bare.
  A value, a text, a heading, a tag and the text of a link are each one JSON
  string or value, so a space at either end shows and a line break is `\n`.
- **No marker.** A line that describes no change, such as an unchanged file,
  has a space in place of the marker.
- **A long target.** A target wider than 48 columns prints whole and pushes
  out its own line only.
- **A long line.** At a terminal, a line wider than the terminal moves its
  detail to the next line at four spaces, and a `→` moves with it:
  `    →  projects/release-plan.md`.
- **Order.** Folders made, folders removed, then the plan's operations in
  plan order, each followed by the rewrites it causes, then the lines that
  have no marker. A rewrite with a skipped occurrence has no change line: a
  message line after the count tells it instead.
- **Count.** A preview ends with a count line: a blank line, then
  `4 changes` or `1 change`, `dim`. It counts the lines that have a marker,
  which are the plan's operations, the rewrites they cause, and the folders
  they make or remove. A rewrite with a skipped occurrence is not counted,
  even where its other occurrences change. A preview with nothing to change
  says so in a status line and has no count line. The outcome of a write has
  no count line.
- **A plan partly in place.** Where some files already hold what the plan
  gives them and others do not, the section header `Original operations`
  stands directly above the change lines. The operations under it, and the
  count, are the plan's original ones. The lines without a marker say which
  files are left to change.

### Message lines

A sentence at column 0, in sentence case and `primary`. These are the only
prose in a rendering.

| Line | Example |
|---|---|
| Status | `Preview for notes. Nothing written.` |
| Result | `Ranked by lexical.`, `Audit record f32d01342a3550002720178642b995cc` |
| Verdict | `Verdict: no matching errors.` |
| Unsatisfied part | `Unsatisfied: Unknown field "nosuch". Check its spelling.` |
| Warning | `Warning: forced schema violation. …`, `Attention: notes: …` |
| Continuation | `More rows. Continue with --cursor 'eyJ…'` |
| Next step | `Next: have your agent turn the schema's commented hints into declarations.` |

- A status line leads, and one blank line follows it when data follows.
- A result line completes the data: the ranking of a search, the audit
  record of a write, the state of the registry. The other lines follow the
  data in the order of the table.
- A line after the data stands directly under it, or under its count line,
  with no blank line. After a record block or a body, which have no count
  line, one blank line comes first.
- A warning line starts with the words that say what it is about:
  `Warning:` for an answer, `Attention:` for a vault, `Problem:` for the
  registry, `Machine:` for a machine file, `Link warning in` for a link, and
  in `serve --check` the level of a finding, such as `warning (registry):`.
  Where a warning names a file and a remedy, each follows on its own line,
  indented under the sentence.

## Commands

Each rendering below is the `records` form off a terminal. At a terminal the
same lines are coloured as [Primitives](#primitives) says.

### find

A record set. The identifier is `path`, which is always the first field and
is never repeated. Each requested column adds a field. A frontmatter field's
label is its key, or `field:KEY` when the key is also the name of a built-in
column or starts with `field:`.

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

- A field the document lacks prints `(absent)`, and a part that cannot be
  read prints `(unknown: REASON)`.
- `fields` lists every frontmatter field as `KEY=VALUE`.
- A collection lists its items, one per line under the value column, each by
  what identifies it: a link by its target as written and, after `→`, the
  document it resolves to, or its health in parentheses when it resolves to
  none or to several; a heading by its marks and text, as in `## Risks`; a
  block by `^ID`; a finding by its severity, kind, target and message.
  Tags are listed on one line. A collection with no item prints `(none)`, and
  one that was cut ends with `(2 of 5 shown)`.
- `body` prints the text, and `(240 of 9000 bytes shown)` after it when it
  was cut.
- No matching document prints `0 records`.

### search

A record set. The identifier is `path`. `score` follows it, then
`explanation` with `--explain`, then the requested columns as in `find`. A
frontmatter field named `score` or `explanation` is labelled `field:KEY`. A
result line that names the ranking follows the count.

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
a record block with one field per key, and its text under `Body:`. The
collections list their items as in `find`.

```text
path      projects/plan.md
links     roadmap → projects/roadmap.md
          welcome#Start here → notes/welcome.md
          missing-note (broken)
headings  # Release plan
          ## Milestones
          ## Risks
blocks    ^pinned
tags      release, planning
findings  warning link/broken "missing-note": the link names no document

Fields:
due     "2027-01-15"
status  "active"
tags    ["release", "planning"]
type    "project"

Body:
# Release plan
```

- **Several targets** print one such block each, with `target` as the first
  field and the identifier, and one blank line between two documents. They
  are not a record set and have no count line. A target that matches no
  document, or several, prints `target` and a `path` that says so in
  parentheses.
- **A heading or block target, and each `--section`,** prints its own block,
  with `section` or `block` as a field and its text under `Body:`. A missing
  or ambiguous section says so in the `section` value.
- **A cut body** is followed by a line that gives the size shown and the
  full size.
- **`--collection`** prints a record set under a section header that names
  the collection and the document. The fields are the keys of the item, a
  span as `LINE:COLUMN`. The identifier is `target` for links, `text` for
  headings, `id` for blocks, `name` for tags and `kind` for findings.

```text
Links of projects/plan.md:
target   roadmap
family   wikilink
embed    false
span     9:57
targets  projects/roadmap.md (suffix roadmap)
health   healthy

target   welcome
family   wikilink
embed    false
anchor   {"kind":"heading","text":"Start here"}
span     10:1
targets  notes/welcome.md (suffix welcome)
health   healthy

2 records
```

### count

- Without `--by`, one status line: `8 documents matched.`
- With `--by`, tally rows under `by KEYS`. A page with no group prints
  `No groups on this page.`

```text
  by type, status
    "meeting" · "draft"   ··········  1
    "project" · "active"  ··········  1
    "task" · "backlog"    ··········  1
    "task" · "done"       ··········  1
```

- With `--summary`, the status line, then tally rows for each key. A line
  directly under a key's rows says how many more groups it has, and gives a
  date key's range.

```text
8 documents matched.

  by status
    (missing)          ··········  3
    (no usable value)  ··········  0
    "draft"            ··········  2
    "active"           ··········  1
    "backlog"          ··········  1
    "done"             ··········  1

  by due
    (missing)          ··········  6
    (no usable value)  ··········  0
    "2027-01-10"       ··········  1
    "2027-01-15"       ··········  1
Earliest "2027-01-10". Latest "2027-01-15".
```

### validate

Findings are a record set. `severity` holds the word, in its severity's
colour, and the identifier is `kind`. A finding also shows its `span`, `hint`, `value`,
candidates, allowed types and rules when it holds them. The verdict covers
every page, not only the one shown.

```text
severity  warning
kind      link/broken
path      projects/plan.md
target    "missing-note"
span      19:45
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
under the key that holds it (`key`, `name`, `pattern`, `target` or `path`); a
facet with no such key, such as `undeclared_tags`, has none. Every other key
of the facet is a field: a string is printed bare, and any other value as
compact JSON.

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
block with the same labels. `vault register`, `vault set` and `vault status`
add the vault's `state`, and `vault status` one field for each thing the host
holds for the vault, such as `control_files`, `engine`, `activated`, `audit`,
`kept` and `history`. `vault resolve` shows no state, and neither does a
`vault set` that changes only audit settings.

```text
Registered "notes".

name    notes
root    /home/sam/notes
schema  (in-vault default)
watch   native
state   unattached
```

In a directory that no registration contains, `vault resolve` prints a status
line, a record block with the suggested `name`, and the next step.

`vault status` without a vault is tally rows. Its header holds the total.

```text
  2 vaults by state
    ready       ··········  1
    warming     ··········  0
    untrusted   ··········  0
    parked      ··········  0
    unattached  ··········  1
```

`vault unregister` answers with status lines. `vault reload` and its dry run
hold no list of changes, so a status line says what happened or would happen.
`vault migrate` shows its plan as [change lines](#change-lines).

`vault rebuild` and its dry run print a status line that says what happens to
the index and the embeddings, then the check of the vault as one record block,
with the labels `serve --check` gives a registration. `work` lists the work of
the rebuild, `first-use work` the work of the check where the rebuild's leaves
some of it out, and `reason` why the rebuild runs. A rebuild that discards
embeddings adds the `sidecar` file it discards and the `target` build that
computes them again. `observe` names the command that follows a rebuild where
the status line does not.

```text
Dry run for "notes": the index is built again from the vault's documents, and the vault runs no semantic engine. Nothing was discarded.

name           notes
compatibility  compatible
root           /home/sam/notes
schema_path    /home/sam/notes/.norn/schema.yaml
semantic       absent
work           rebuild the index from the vault: a rebuild was asked for
reason         requested
observe        vault_status
```

### Previews and writes

`new`, `set`, `edit`, `move`, `delete`, `rewrite-wikilink`, `repair`, `apply`
and `init` share one rendering. A preview is a status line, change lines and
their count.

```text
Preview for notes. Nothing written.

  + create folder     work
  - remove folder     tasks
  ~ move document     tasks/fix-bug.md   →  work/fix-bug.md
  ~ rewrite wikilink  notes/welcome.md      "tasks/fix-bug" → "work/fix-bug"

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
| Create by rule | `+` | `create by rule` | the rule | the supplied fields, variables and text |
| Create in the inbox | `+` | `create in inbox` | the inbox | the supplied fields, variables and text |
| Move | `~` | `move document`, `move folder` | the source | `→` the destination |
| Delete | `-` | `delete document` | its path | what happens to backlinks |
| Rewrite a link or tag | `~` | `rewrite wikilink`, `rewrite Markdown link`, `rewrite link`, `rewrite tag` | the document that holds it | `FROM → TO` |
| Rewrite an anchor | `~` | the link's action and `anchor` | the document that holds it | the link's address, then `FROM → TO` |
| Retarget wikilinks | `~` | `retarget wikilinks` | the old target | `→` the new target |
| Replace text | `~` | `replace text` | the document | `OLD → NEW` |
| Replace a body | `~` | `replace body` | the document | the text |
| Replace a section | `~` | `replace section` | the document | the heading and the text |
| Add text | `+` | `append to section`, `insert before heading`, `insert after heading` | the document | the heading and the text |
| Delete a section | `-` | `delete section` | the document | the heading |
| Write a control file | `~` | `write control file` | the file | its text |
| A folder the change makes or removes | `+`, `-` | `create folder`, `remove folder` | the folder | |
| A file the change leaves behind | | `leave behind` | the file | |
| A file of a plan that is partly in place | | `unchanged`, `already landed`, `pending` | the file | |

An operation of an authored plan that carries an `id` or a `requires` list
shows them at the end of its detail, in parentheses. A plan note and an
operation's note are message lines after the count. So is a link rewrite with a
skipped occurrence, in place of its change line, because the plan does not say
whether any other occurrence can change. A link warning, and a document whose
link warnings are incomplete, is a warning line.

The outcome of a write is a status line, a change line for each file with what
became of it, and the audit record as a result line.

```text
Applied to notes.

  ~ changed    notes/welcome.md
  + created    projects/long-view.md
    unchanged  projects/plan.md
  - deleted    projects/roadmap.md
Audit record f32d01342a3550002720178642b995cc
```

- A folder that the write made or removed is a change line, `created folder`
  or `removed folder`.
- An outcome with no file prints its status line and then the lines that
  follow the data.
- A change that was already made prints a status line, its files as change
  lines and the audit record.
- A repair adds, after the change lines: a record block with the generation
  of the findings it read and the number of selected findings that remain;
  under `Citations:`, a record set of the findings each operation answers,
  with `operation` as the identifier and the operation's `change` in its
  first record only; under `Skipped findings:`, a record set of the findings
  it left alone, with `path` as the identifier and the reason and evidence of
  each; its planning conditions and advisories as message lines; and the
  continuation line. In a repair that was applied, the audit record line comes
  before these parts, directly under the change lines, or under the status
  line when no file changed.
- `init` in a directory that no registration contains prints a status line,
  a record block with the suggested `name` and what accepting would do, and
  the next step.
- An `init` that finds a schema written while it ran writes nothing. It
  prints a status line, then what the audit history holds of its attempt, in
  the sentence that a refusal prints.

### audit

`audit` is a record set of entries, newest first. The identifier is `id`.
`targets` holds one line for each file: the change, the path, the names of
the changed fields, and its result when that is not the plain outcome.

```text
id       f32d01342a3550002720178642b995cc
started  2026-12-29T05:30:59.781Z
outcome  complete
command  move
targets  edit notes/welcome.md
         move projects/roadmap.md -> projects/long-view.md
         edit projects/plan.md

1 record
```

- A record also shows, when it holds them: `forced`, `approval`, `cause`,
  `settled`, the findings a repair `skipped`, the folders made and removed,
  the number of targets not shown, and under `holds_text` that it holds the
  text of its files. A target's line adds what Norn saw of it later and its
  path outside the vault.
- A mark, such as a gap in the history, is a record whose first field is
  `mark`, with `at` and its sentence under `facts`.
- `--record` adds every field the record holds, and under each target's
  line, indented, its hashes and stored text.
- A vault with no history prints one status line and no count.

`audit archives` is a record set. The identifier is `history`. An archive
with no record has no dates, and one that cannot be read shows `history`, the
cause and the detail.

```text
history  fb1ca1cdb68ff4c99f2a294a3e05245c
vault    "empty"
root     /home/sam/empty
records  1
from     2026-12-29 05:31:01 UTC
to       2026-12-29 05:31:01 UTC
kept     forever

1 record
```

`audit purge` prints a status line, then the deleted archive as a record
block with the same fields, its directory and one line for each file.

### token

`token list` is a record set. The identifier is `label`. `token add` and
`token revoke` answer with status lines.

```text
label    default
created  2026-12-29 05:30:29 UTC

1 record
```

### Installation commands

`doctor`, `serve --check`, `serve --prepare`, `install`, `self-update`,
`service` and `--version` each print one record block under a section header
or after a status line. `service status` prints its record block alone, and
the other `service` actions print it after a status line. Their labels are
plain lowercase words or phrases, also where a line shows one key's value,
and a name written in capitals keeps them, as the
[record block](#record-block) says of labels.

`doctor` adds the registry: the vaults by state as tally rows, the engines as
a record set whose identifier is `name`, then the state of the registry. A
sound registry has a result line. A registry with problems has a `Problem:`
line for each instead. A vault that needs attention and a machine finding are
warning lines too, and a registry that cannot be reached is a status line in
place of the tally. `doctor --recover-audit` prints a status line,
one record block and its warnings.

```text
Installation
config directory  /home/sam/.config/norn (present)
token file        present, holding a token to connect with
host log          /home/sam/.local/state/norn/serve.log (usable)
endpoint          127.0.0.1:28472 answers: a verified host, started explicitly, build 1.0.0+0a1b2c3d

Registry
  1 vault by state
    ready       ··········  1
    warming     ··········  0
    untrusted   ··········  0
    parked      ··········  0
    unattached  ··········  0

name   notes
state  section not delivered, engine off.

1 record
Registry: sound
```

`serve --check` and `serve --prepare` add the registrations as a record set
whose identifier is `name`. `serve --check` shows each one's `compatibility`
and the paths and settings its report holds, and `serve --prepare` each one's
`transition`. Inside `install` and `self-update`, the sentence that names the
prepared build is the section header of that record set.

## Add a command

1. **Name the unit.** A document, a finding, a registration, a change. Choose
   the key that identifies one unit as the identifier of its record.
2. **Compose from the primitives.** A set of things is a record set. A
   grouped count is tally rows. A classification is a severity tally. A
   mutation is change lines. One object is a record block. If none fits, change
   this document before inventing a line.
3. **Register `records`, `json` and `jsonl`.** Add `table` only when the
   answer is a set of comparable rows that a grid serves.
4. **Carry everything.** Show the continuation cursor, each warning and each
   unsatisfied part that the JSON form holds.
5. **Read it with `NO_COLOR=1` and in a pipe.** If a distinction is lost, the
   layout is wrong.

## Not allowed

- A grid, a rule line or box drawing in `records`.
- Two blank lines in a row, outside a document's own text.
- A progress bar or a spinner in a result. Progress goes to stderr, at a
  terminal only.
- Colour in `json` or `jsonl`.
- A glyph outside [Glyphs](#glyphs).
- A part indented deeper than four spaces. The later lines of a value stand
  under the value.
- A distinction that only colour carries.
