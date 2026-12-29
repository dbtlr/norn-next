# Move a vault from legacy Norn

Use this guide to move a vault, its scripts and its agents from legacy Norn
(0.48.3) to this Norn. Follow the sections in order on a disposable copy.
Connect agents to the real vault only after the copy gives the answers you
expect.

**Norn converts nothing for you, and it does not warn you about most of what
changed.** It does not read `.norn/config.yaml`, and it does not say that the
file is there. Some old commands still succeed and select other notes.

Your notes stay as they are. Norn changes one only when you ask it to.

## Know what does not carry over

| Legacy Norn | This Norn | What to do |
|---|---|---|
| Rules in `.norn/config.yaml` | The file is not read, and nothing reports it | [Write a schema](#convert-the-rules) |
| `NORN_ROOT` | Ignored, without a warning | [Name the vault](#select-the-vault-by-name-or-directory) |
| `find --text needle` | Compares a field called `text`, and can succeed | [Search for words](#replace---text) |
| `find --not-in` | Retired. Exits 3 with no notes | [Repeat `--not-eq`](#replace---not-in) |
| `find --format paths` | Retired. Exits 2 | [Read the JSON](#extract-paths) |
| `records` at a terminal, paths in a pipe | `records` in both, with another layout | [Read JSON in scripts](#change-scripts-that-read-records) |
| `repair --skip-reason` | Retired. Exits 2 | [Filter the saved preview](#read-skipped-findings) |
| `links.alias_field` | No successor | [Convert the links](#convert-links-that-use-an-alias) |
| `vault.repair` as a read-only plan | `repair` writes | [Call `preview`](#move-agents-and-mcp-clients) |
| MigrationPlan v2 files | Refused | [Write the operations again](#write-saved-plans-again) |

The recipes on this page use [`jq`](https://jqlang.org), version 1.7 or later. An
older version can round a long number, and Norn then refuses the plan that holds
it. A command that Norn refuses prints an error and leaves the file it was to
write empty, and `jq` prints nothing for an empty file. A read of a field that Norn
does not know exits 3 and prints no error when its output goes to a file. That
file names the field under `.unsatisfied`. **Read "no output" as an answer only
where no error stands above it and `.unsatisfied` in the file is `[]`.**

Some recipes write files such as `page.json`, `preview.json`, `plan.json`,
`aliases.json` and `broken.json` into the working directory. They replace a file
that already has that name, also through a symbolic link. A preview or a plan can
hold text from your notes. **Run them from an empty directory outside your vault
that only you can enter**, such as one that `mktemp -d` makes. Return to it after
the examples on this page that use `cd`.

## Work on a disposable copy

Install this Norn beside the legacy one and give it private directories. The
[installation guide](install.md#run-the-candidate-beside-legacy-norn) has the
steps. Then copy the vault and register the copy. Keep the `/.`: without it, the
notes land one folder too deep. Where `~/notes` is a symbolic link, the copy then
holds only that link, and Norn sees no notes in it. The copy does not take over
the permissions of the folder `~/notes`, so `chmod` closes it to other users.

```sh
mkdir -p ~/norn-next/notes
chmod 700 ~/norn-next/notes
cp -R ~/notes/. ~/norn-next/notes
norn vault register ~/norn-next/notes --name notes
```

Every command on this page names the vault `notes`, which is this copy. Before
you run one, check which directory the name stands for:

```sh
norn vault list
```

**The root it shows must be the directory of the copy.** If it is the vault you
work in, stop: the commands on this page would change your notes.

## See what an unconverted copy does

The examples here, in [Convert the rules](#convert-the-rules) and in [Check the
converted copy](#check-the-converted-copy) use a vault with these notes:

| Note | Frontmatter |
|---|---|
| `archive/old.md` | `type: meeting` |
| `meetings/kickoff.md` | `type: meeting`, a `date`, `project: "[[plan]]"` |
| `meetings/review.md` | `type: meeting`, `project: "[[plan]]"` |
| `projects/plan.md` | `type: project`, `status: draft` |
| `templates/meeting.md` | `type: meeting` |

Its legacy configuration kept `archive/` out of Norn and `templates/` out of
validation. It required a `date` and a `project` in every meeting, and the
project had to be a project note.

The copy still has only its legacy configuration. Norn lists every note,
the ignored one included:

```sh
norn --vault notes find
```

```text
path  archive/old.md

path  meetings/kickoff.md

path  meetings/review.md

path  projects/plan.md

path  templates/meeting.md

5 records
```

It finds nothing wrong, because it knows no rules:

```sh
norn --vault notes validate
```

```text
0 records
Verdict: no matching errors.
```

Do not read any of these answers as a sign that your rules moved:

- **`norn serve --check` reports the vault as `compatible` or needing only
  `lossless work`.** The check asks whether this build can open the vault. It
  does not look for legacy rules.
- **`norn --vault notes vault migrate` answers that the control files are
  already current.** It checks the two files this Norn reads. A missing file
  counts as current.
- **`norn --vault notes init` creates a starter schema.** The starter declares
  nothing. It lists the fields it found as comments, and takes nothing from
  `.norn/config.yaml`.

After the first command that reads the vault, `norn vault status --vault notes`
warns that the vault has no schema. That warning does not mention the legacy
file, and it goes away when `init` writes the starter, although still no rule
applies.

```sh
norn --vault notes vault migrate --dry-run
```

```text
Preview for notes. Control files are already current. Nothing written.
```

## Decide where the schema lives

Norn reads two control files for a vault:

- **The vault schema** holds the rules. It is `.norn/schema.yaml` in the vault,
  unless you register the vault with `--schema FILE`. Then that file is the only
  schema, and Norn ignores a `.norn/schema.yaml` that stands beside it. `init`
  never writes to a registered file.
- **`.norn/config.toml`** holds the settings of search engines, under `engine`.
  It holds no rules. Norn ignores its other keys, and `norn serve --check` lists
  them as ignored.

The two files in `.norn/` are optional. A missing one means the defaults, which
declare nothing. A file that you name with `--schema` is not optional. If Norn
cannot read it when it loads the vault, every read of the vault is refused. A
vault that is already loaded keeps its last good schema until the host stops or
the registration changes.

Do not register `.norn/config.yaml` with `--schema`. The registration succeeds,
and then every read of the vault is refused, because the file is not a schema.

To move a registered vault back to its own `.norn/schema.yaml`, run
`norn vault set --vault notes --default-schema`.

## Convert the rules

Write the rules again in `.norn/schema.yaml`. No command translates them. For
the vault above, the schema is:

```yaml
version: 1
fields:
  date: { type: date }
  project: { type: link, shape: single }
paths:
  exclude: ["archive/**"]
  validation_exempt: ["templates/**"]
rules:
  meeting:
    severity: error
    match: { frontmatter: { type: meeting } }
    required: { date: , project: }
    target_type: { project: project }
```

The rule reads: a note with `type: meeting`, in any folder, must have a `date`
and a `project`, and the project must link to a note with `type: project`.

These settings have a direct counterpart:

| Legacy setting | Schema | Difference |
|---|---|---|
| `files.ignore` | [`paths.exclude`](cli.md#keep-paths-out-of-the-vault) | The notes leave the vault: no search, no links to them, no writes |
| `validate.ignore` | [`paths.validation_exempt`](cli.md#exempt-templates-from-validation) | The notes stay in the vault and are not judged |
| `field_references` | [`target_type`](cli.md#check-the-type-of-the-note-a-field-links-to) | Findings have the kind `field/wrong-target-type` |
| `move_document` with `to_directory` or `to_path` | [`allowed_paths.route`](templates.md#move-from-to_directory-and-to_path) | Tokens take double braces |

Choose between the two path lists by what you want to read, not by the legacy
name. **An excluded note is gone from every answer**, although Obsidian still opens
it. A link to it is reported as broken, unless a short link also fits one other
note of the same name. Then the link leads to that note, and nothing reports it.
When both lists match a path, the path is excluded.

Read there how the globs match before you copy one. Then compare the list of
notes, as [Check the converted copy](#check-the-converted-copy) shows.

Creation rules change too. Read [Move from older
templates](templates.md#move-from-older-templates) before you copy a rule that
uses `{{title}}`, `slugify` or a date format.

An unknown key makes the whole schema invalid, so a misspelled section cannot
pass unseen.

### Give each field name one type

A field has one declared type in the whole vault, as a property has in Obsidian.
Different rules can require different fields and allow different values, but they
cannot give one field two types.

This example is a vault of its own, with only the notes below. Suppose `source`
held a link in research notes and plain text in meeting notes:

| Note | `type` | `source` |
|---|---|---|
| `meetings/both.md` | `meeting` | `Mail`, beside `source_text: Letter` |
| `meetings/kickoff.md` | `meeting` | `Phone call` |
| `research/trains.md` | `research` | `"[[Handbook]]"` |

First list the values that stand, and look for notes that already use one of the
new names. This vault has one, `meetings/both.md`:

```sh
norn --vault notes find --has source --col type --col source
norn --vault notes find --has source_text --col source_text
```

```text
path    meetings/both.md
type    "meeting"
source  "Mail"

path    meetings/kickoff.md
type    "meeting"
source  "Phone call"

path    research/trains.md
type    "research"
source  "[[Handbook]]"

3 records
path         meetings/both.md
source_text  "Letter"

1 record
```

If no note uses a new name, the second command exits 3 and calls the field
unknown. That is the answer you want.

The new name will follow the note's type, not the value. So also look for a value
that does not fit, such as a link in a meeting note, and settle it by hand.

Then give each meaning a field of its own, and let each rule rename the old one.
**In a vault that has a schema, add these fields and entries to it. Do not replace
the file**, or the rules it holds are gone. Where it has a rule for the same notes,
put `required` and `forbidden` into that rule:

```yaml
version: 1
fields:
  source_note: { type: link }
  source_text: { type: text }
rules:
  research:
    match: { frontmatter: { type: research } }
    required: { source_note: }
    forbidden: { source: { rename_to: source_note } }
  meeting:
    match: { frontmatter: { type: meeting } }
    required: { source_text: }
    forbidden: { source: { rename_to: source_text } }
```

Load the schema and preview the renames:

```sh
norn --vault notes vault reload
norn --vault notes repair --kind field/forbidden --threshold declared --dry-run
```

The preview renames `source` in `meetings/kickoff.md` and `research/trains.md`.
It skips `meetings/both.md` as `rename_onto_occupied_field`, because that note
already has a `source_text`. Settle such a note by hand.

After you apply the repair, look for `source` in everything that names the
field: rule selectors, creation rules, templates, scripts and saved queries. **An
old query for `source` still succeeds**, because the schema names the field. It
finds only the notes that still have it, or none.

For the meeting notes above, the changes look like this:

| Place | Before | After |
|---|---|---|
| Rule selector | `match: { frontmatter: { source: Mail } }` | `match: { frontmatter: { source_text: Mail } }` |
| Creation rule | `frontmatter_defaults: { source: Mail }` | `frontmatter_defaults: { source_text: Mail }` |
| Template note | `source: Mail` | `source_text: Mail` |
| Query | `norn --vault notes find --eq 'source:Phone call'` | `norn --vault notes find --eq 'source_text:Phone call'` |

## Check the converted copy

Load the schema. `vault reload` exits 24 when no command has read the vault since
the host started, and a host that a command started exits after 30 minutes
without requests. Then run any read, such as `find`, which loads the schema as it
stands.

```sh
norn --vault notes vault reload
```

If the reload is refused, the vault keeps the last good schema. The message does
not say what is wrong. `norn vault status --vault notes` does.

Check four things before you go on.

**1. The rules in force.** Compare them with your legacy configuration, rule by
rule:

```sh
norn --vault notes describe --facets declared_field --facets path_rule --facets rule
```

```text
facet       declared_field
key         date
field_type  date

facet       declared_field
key         project
field_type  link
shape       single

facet    path_rule
pattern  archive/**
rule     exclude

facet    path_rule
pattern  templates/**
rule     validation_exempt

facet        rule
name         meeting
severity     error
match        {"frontmatter":{"type":["meeting"]}}
required     {"date":null,"project":null}
target_type  {"project":["project"]}

5 records
```

**2. The notes Norn sees.** The archive is gone, and the template is still there:

```sh
norn --vault notes find
```

```text
path  meetings/kickoff.md

path  meetings/review.md

path  projects/plan.md

path  templates/meeting.md

4 records
```

**3. The findings.** The template lacks a `date` as well, and is not reported.
The command exits 4, because it found an error:

```sh
norn --vault notes validate
```

```text
severity  error
kind      field/required-missing
path      meetings/review.md
target    "date"
message   `meetings/review.md` disagrees with the vault's schema: a field its rules require is missing
rules     "meeting"

1 record
Verdict: at least one matching error was found.
```

**4. The notes a write would change.** Preview the bulk writes you use. Being
exempt from validation does not protect a template from them:

```sh
norn --vault notes set --eq type:meeting --set reviewed=no --dry-run
```

```text
Preview for notes. Nothing written.

  ~ set field  meetings/kickoff.md       reviewed: "no"
  ~ set field  meetings/review.md        reviewed: "no"
  ~ set field  templates/meeting.md      reviewed: "no"

3 changes
```

To keep the templates out, add a filter that only the other notes pass, such as
`--path 'meetings/**'`.

**Rules also refuse writes.** Once a rule applies, Norn refuses a write that would
add a violation, whether the rule's severity is `error` or `warning`. A note that
already breaks a rule can still be changed, if the change adds no violation.
`--force` lets a violation through and reports it. Preview what your scripts and
agents write, so that they do not meet their first refusal on the real vault.

`target_type` is the exception. `validate` reports a link to a note of the wrong
type, and no write is refused for it.

### Move a template out of its folder

A template is judged where it lands. In `meetings/` the rule applies, so this
move is refused with exit 22 and changes nothing:

```sh
norn --vault notes move templates/meeting.md meetings/standup.md --yes
```

Give the note its required fields first, then move it:

```sh
norn --vault notes set templates/meeting.md --set date=2026-03-09 --set 'project=[[plan]]' --yes
norn --vault notes move templates/meeting.md meetings/standup.md --dry-run
```

`--force` lets the move through and reports each violation. The note then
stands in `meetings/` with an error. To make many notes from one template, keep
the template where it is and write a [creation rule](templates.md).

## Select the vault by name or directory

**`NORN_ROOT` is ignored.** Norn does not fall back to it, does not warn that it
is set, and does not notice when it names another vault than the one you change.
A script that relied on it now works on whatever vault contains its working
directory. Where no registered vault does, a command that needs one exits 21.

Norn selects a vault in this order:

1. `--vault NAME`, wherever you are.
2. `-C DIR`, as if you had started in `DIR`.
3. The working directory.

A directory anywhere inside a registered vault selects that vault. Paths of
notes always start at the vault root, not at that directory. `apply` is an
exception: a plan names its own vault, wherever you run it.

Suppose `notes` and `journal` are both registered and both hold
`projects/plan.md`. This script still sets the old variable, and changes the
wrong vault:

```sh
export NORN_ROOT="$HOME/norn-next/journal"
cd ~/norn-next/notes
norn set projects/plan.md --set status=active --dry-run
```

```text
Preview for notes. Nothing written.

  ~ set field  projects/plan.md      status: "active"

1 change
```

Replace the variable with a name or a directory:

```sh
cd ~/norn-next/notes
norn --vault journal set projects/plan.md --set status=active --dry-run
norn -C ~/norn-next/journal set projects/plan.md --set status=active --dry-run
```

```text
Preview for journal. Nothing written.

  ~ set field  projects/plan.md      status: "active"

1 change
Preview for journal. Nothing written.

  ~ set field  projects/plan.md      status: "active"

1 change
```

The first line of a preview names the vault. To check a directory without a
write, ask which registration contains it:

```sh
norn -C ~/norn-next/journal vault resolve --format json | jq -r .registration.name
```

```text
journal
```

Remove `NORN_ROOT` from your shell files, services and client settings, so that
nobody trusts it later.

## Update queries

### Replace `--text`

`--text needle` searched for a piece of text in the body. Here `--FIELD VALUE`
is [shorthand for a field](cli.md#read-documents), so the same words now mean
`--eq text:needle`. The command succeeds and selects other notes.

Take a note `field.md` with `text: needle` in its frontmatter, and a note
`body.md` with "A needle in the text." in its body:

```sh
norn --vault notes find --text needle
norn --vault notes find --matches needle
```

```text
path  field.md

1 record
path  body.md

1 record
```

If neither a note nor the schema has a field called `text`, the first command
exits 3 instead.

`--matches` finds whole words, and words by how they begin with
`--matches 'need*'`. **It does not replace a search for any piece of text.** It
cannot find the middle or the end of a word, and no filter for the body can.
[Search for words and prefixes](cli.md#search-for-words-and-prefixes) says what
counts as a word.

To find an arbitrary piece of text, search the files themselves with a tool such
as `grep`. It knows nothing of the paths your schema excludes.

### Replace `--not-in`

Repeat `--not-eq` once for each value. Take five notes with these values of
`status`: `active`, `[active, done]`, `archived`, null, and none at all.

```sh
norn --vault notes find --not-eq status:done --not-eq status:archived
norn --vault notes count --not-eq status:done --not-eq status:archived
```

```text
path  active.md

path  missing.md

path  null.md

3 records
3 documents matched.
```

- A note whose list holds an excluded value is left out, here `[active, done]`.
- A note without the field, or with it null, passes. Add `--has status` to leave
  those out.
- A comma does not separate values. `--not-eq status:done,archived` compares with
  the text `done,archived`, so it leaves nothing out here.

`find --not-in` and `count --not-in` exit 3 and report an unknown field `not-in`.
Their answer holds no notes, so a script that ignores the exit status reads it
as "nothing matches".

### Check filters on a tag

`--tag area` selects the notes tagged `#area` and those tagged with anything
nested under it, such as `#area/work`. **This holds for `set` and `repair` too.**
Earlier development builds of this Norn matched the complete name alone. Use
`--tag-exact` for that.

Compare both lists before a bulk write. Here one note each has the tag `#area`,
`#area/work`, `#area/work/client` and `#area51`:

```sh
norn --vault notes set --tag area --set reviewed=no --dry-run
norn --vault notes set --tag-exact area --set reviewed=no --dry-run
```

```text
Preview for notes. Nothing written.

  ~ set field  area.md        reviewed: "no"
  ~ set field  client.md      reviewed: "no"
  ~ set field  work.md        reviewed: "no"

3 changes
Preview for notes. Nothing written.

  ~ set field  area.md      reviewed: "no"

1 change
```

Neither selects `#area51`.

### Check filters on severity

`--severity` selects one level and no other. In earlier development builds of
this Norn, `--severity warning` selected errors as well. Leave the option out to
select both. The same holds for `severity` over MCP.

Take a vault with two errors and one warning, a broken link:

```sh
norn --vault notes validate --severity warning --summary
```

```text
  ⚠  1 warning

  warnings by kind
    link/broken  ··········  1
Verdict: no matching errors.
```

**This command exits 0 although the vault has errors**, because it did not
select them. A check that must fail on an error leaves the option out:

```sh
norn --vault notes validate --summary
```

```text
  ⚠  1 warning
  ✘  2 errors

  warnings by kind
    link/broken  ··········  1

  errors by kind
    field/required-missing  ··········  2
Verdict: at least one matching error was found.
```

It exits 4.

`repair --severity` chooses findings in the same way. Here each error has a
fix, and the broken link has none. The preview of the warnings holds no fix, and
the preview without the option holds both:

```sh
norn --vault notes repair --severity warning --dry-run --format json |
  jq -c '{fixes: (.report.plan.operations | length), skipped: [.report.plan.provenance.skipped[].kind]}'
norn --vault notes repair --dry-run --format json |
  jq -c '{fixes: (.report.plan.operations | length), skipped: [.report.plan.provenance.skipped[].kind]}'
```

```text
{"fixes":0,"skipped":["link/broken"]}
{"fixes":2,"skipped":["link/broken"]}
```

`repair --threshold` is something else: it chooses how sure a fix must be, not
which findings to look at.

### Change scripts that read `records`

`records` is again the default human format, at a terminal and also in a pipe.
**Legacy `find` printed bare paths into a pipe, and this one prints records
there**, so a script that piped `find` without `--format` reads other text.

The layout differs from the legacy one, as the examples on this page show:

- The path is a labelled line like every other value. Legacy Norn printed it
  alone and indented the fields under it.
- One blank line separates two records. Legacy Norn drew a rule line there.
- The count, such as `3 records`, comes last and not first. An empty answer
  prints `0 records`. A line about the whole answer, such as the verdict of
  `validate`, follows the count.

**Do not parse this text in a script.** Read `--format json` or
`--format jsonl`, whose shapes the [CLI guide](cli.md#output-formats) describes.
[Norn CLI output standard](cli-output.md) shows the layout of every command.

### Extract paths

`--format paths` is retired. Read the paths from the JSON report. They start at
the vault root.

This prints one page:

```sh
norn --vault notes find --eq status:draft --col path --format json > page.json
jq -r '.report.page.rows[].path' page.json
```

If it prints no path, run `jq -c .unsatisfied page.json`. Only `[]` means that no
note matches. Anything else names what Norn could not answer, such as a field that
no note has.

**One page is not the whole answer.** A page holds 100 notes unless you set
`--limit`, which takes at most 1024. When `.report.page.next` is not null, more
notes follow.

The next script prints every path, or no path at all. **Save it as a file, such
as `paths.sh`, and run it with `sh paths.sh`.** Do not paste it into a terminal.
zsh reads parts of it differently, and its `exit` would close your shell.

```sh
page=$(mktemp) && paths=$(mktemp) || exit 1
trap 'rm -f "$page" "$paths"' EXIT
cursor=
while :; do
  norn --vault notes find --eq status:draft --col path --format json \
    ${cursor:+--cursor "$cursor"} > "$page" || {
    status=$?
    cat "$page" >&2
    exit "$status"
  }
  jq -c '.advisories[]' "$page" >&2 || exit 1
  jq -e '.unsatisfied == [] and .report.page.moved == []' "$page" > /dev/null || {
    echo 'A page is incomplete, or the vault changed since the last one.' >&2
    exit 1
  }
  jq -r '.report.page.rows[].path' "$page" >> "$paths" || exit 1
  cursor=$(jq -r '.report.page.next // empty' "$page") || exit 1
  [ -n "$cursor" ] || break
done
cat "$paths"
```

- It stops on any exit status but 0, which includes the exit 3 of a field that
  Norn does not know.
- It prints advisories on standard error.
- It stops when `.report.page.moved` is not empty. Then the vault changed since
  the page before, and a note can be missing or listed twice.
- **Repeat the same filters with a cursor.** `find` refuses a cursor from other
  filters: it says that the cursor belongs to another query, and exits 2. Run it
  again without `--cursor` to start from the first page. A cursor from an earlier
  version of Norn records no query, so `find` takes it with any filters.

A path can hold spaces, so read the output line by line. It holds no line break,
because Norn takes no such file into the vault.

### Read skipped findings

`--skip-reason` is retired. Save the preview of the repair, then filter the
copy that you read:

```sh
norn --vault notes repair --dry-run --format json > preview.json &&
  jq -c '.report.plan.provenance.skipped[] | select(.reason == "no_declared_fix")' preview.json
```

```text
{"finding":1,"reason":"no_declared_fix","path":"tasks/a.md","kind":"field/required-missing","field":"owner"}
{"finding":4,"reason":"no_declared_fix","path":"tasks/a.md","kind":"link/broken","link":"gone"}
```

Each row names the note and the kind, and the field, link or tag where the
finding is about one. No output means that this batch skipped nothing for that
reason, if `repair` printed no error. A refused `repair` leaves `preview.json`
empty.

**The filter chooses what you read, not what the repair does.** To apply the
repair, keep the plan whole:

```sh
jq '.report.plan' preview.json > plan.json
norn apply plan.json --dry-run
```

A preview covers one batch. When `.report.plan.provenance.cursor` holds a value,
run the same repair with `--cursor` and that value, and read the skipped findings
of each batch.

## Convert links that use an alias

`links.alias_field` has no successor. An `aliases` field is ordinary metadata
here: you can search it, and no link resolves through it. A link such as `[[AI]]`
to a note `Artificial Intelligence.md` with the alias `AI` is now broken.

Write the note's name in the link and keep the alias as display text:

| Before | After |
|---|---|
| `[[AI]]` | `[[Artificial Intelligence\|AI]]` |
| `[[AI#History]]` | `[[Artificial Intelligence#History\|AI > History]]` |
| `[[AI#^claim\|the claim]]` | `[[Artificial Intelligence#^claim\|the claim]]` |

Keep every heading, block and display text. A link in a table needs the backslash
in `\|`. Elsewhere write `|` alone, although Obsidian and Norn read `\|` the same
way there.

**Do not replace these links blindly.** Two notes can share an alias, and only a
person can say which one a link meant. The rest of this section uses these notes:

| Note | Content |
|---|---|
| `Artificial Intelligence.md` | `aliases: [AI]` |
| `Mars (planet).md` | `aliases: [Mars]` |
| `Mercury (element).md` | `aliases: [Mercury]` |
| `Mercury (planet).md` | `aliases: [Mercury]` |
| `myths/Mars.md` | No alias |
| `reading.md` | Links to `[[AI]]`, `[[AI#History]]`, `[[AI#^claim\|the claim]]`, `[[Mars]]` and `[[Mercury]]` |

**1. List the broken links that match an alias.** Each line gives the note, the
link, and a note with that alias. If your legacy setting named another field than
`aliases`, use that name in the first command and in the script:

```sh
norn --vault notes find --has aliases --col aliases --limit 1024 --format json > aliases.json
norn --vault notes validate --kind link/broken --limit 1024 --format json > broken.json
jq -es 'length == 2 and all(.unsatisfied == [] and .report.page.next == null)' aliases.json broken.json > /dev/null || echo 'Incomplete.'
jq -r --slurpfile notes aliases.json '
  [$notes[0].report.page.rows[]
    | .path as $path
    | .fields.value.aliases
    | (.items // [.])[]
    | {name: (.raw // empty | ascii_downcase), path: $path}] as $aliases
  | .report.page.rows[]
  | . as $link
  | (.target | split("#")[0] | ascii_downcase) as $name
  | $aliases[]
  | select(.name == $name)
  | [$link.path, $link.target, .path]
  | join(" | ")' broken.json
```

```text
reading.md | AI | Artificial Intelligence.md
reading.md | AI#History | Artificial Intelligence.md
reading.md | AI#^claim | Artificial Intelligence.md
reading.md | Mercury | Mercury (element).md
reading.md | Mercury | Mercury (planet).md
```

A link with several notes in the last column, such as `[[Mercury]]`, has several
candidates. Read the sentence around it and decide.

**An empty list does not prove that no such link is left.**

- If the output starts with `Incomplete.`, Norn refused one of the commands, no
  note has the field you named, or one of the lists has another page. A refused
  command prints an error and leaves its file empty. `.unsatisfied` and
  `.report.page.next` in the two files tell the other causes apart.
- `validate` reports no link in a note under `paths.validation_exempt`, so links
  in your templates are missing here. Search those folders with a tool such as
  `grep`.
- The script ignores case for the letters A to Z only. For the alias `École` it
  does not list `[[école]]`, although Norn takes the two for one name. Read the
  rest of `norn --vault notes validate --kind link/broken` for such links.

**2. Check the aliases that are also the name of a note.** A link to such a name
is not broken, so step 1 does not list it. Where one note has that name, the link
leads there, and that may not be the note with the alias. For each alias, ask what
the name resolves to and which notes link there:

```sh
norn --vault notes find --resolves Mars
norn --vault notes find --links-to Mars
```

```text
path  myths/Mars.md

1 record
path  reading.md

1 record
```

Here `[[Mars]]` in `reading.md` opens `myths/Mars.md`. If the planet was meant,
write `[[Mars (planet)|Mars]]`.

Where `--resolves` lists several notes, Norn follows the link to none of them,
and `--links-to` does not find it under either path. List such links with
`norn --vault notes validate --kind link/ambiguous`. Then write each one with the
name of the note that was meant, or with its path if two notes share that name.

**3. Change one note at a time**, and preview each change:

```sh
norn --vault notes edit reading.md --dry-run \
  --edit '{"edit":"str_replace","old_str":"[[AI]]","new_str":"[[Artificial Intelligence|AI]]"}' \
  --edit '{"edit":"str_replace","old_str":"[[AI#History]]","new_str":"[[Artificial Intelligence#History|AI > History]]"}' \
  --edit '{"edit":"str_replace","old_str":"[[AI#^claim|the claim]]","new_str":"[[Artificial Intelligence#^claim|the claim]]"}'
```

Each `old_str` must stand exactly once in the note. If a link stands twice,
include a few words around it.

`norn --vault notes rewrite-wikilink AI 'Artificial Intelligence'` changes the link
in every note at once, and **does not add display text**. `[[AI]]` becomes
`[[Artificial Intelligence]]`, so the sentence reads differently. Use it only
where that is what you want.
It leaves a link it cannot rewrite, such as one in a YAML flow list, as it was,
and names the note in a `Link warning`. Change those links by hand.

**4. Check the result.** After you apply the change, run step 1 again, list the
links of kind `link/ambiguous` again, and search the exempt folders again. Then
confirm that the links reach the note you meant:

```sh
norn --vault notes find --links-to 'Artificial Intelligence'
```

## Create notes from an inbox

An inbox numbers what it captures: its target must hold `{{seq}}`. For a file
named after a title, write a creation rule beside it. In a vault that has a schema,
add the two sections to it:

```yaml
version: 1
inbox:
  target: "Inbox/note-{{seq}}.md"
creatable:
  capture:
    target: "Inbox/{{var.title|slug}}.md"
    variables: [title]
```

[Load the schema](#check-the-converted-copy) after each change to it:

```sh
norn --vault notes vault reload
```

The two take the title in different ways. `--set` writes a field, and `--var`
fills the path. In a vault that already holds `Inbox/note-1.md`:

```sh
norn --vault notes new --set "title=Spring Launch" --dry-run
norn --vault notes new --as capture --var "title=Spring Launch" --dry-run
```

```text
Preview for notes. Nothing written.

  + create document  Inbox/note-2.md      "---\ntitle: Spring Launch\n---\n"

1 change
Preview for notes. Nothing written.

  + create document  Inbox/spring-launch.md      ""

1 change
```

**The second note does not hold the title.** A variable in the path writes no
frontmatter. To keep the title as it was typed, add a default to the rule and
reload:

```yaml
version: 1
inbox:
  target: "Inbox/note-{{seq}}.md"
creatable:
  capture:
    target: "Inbox/{{var.title|slug}}.md"
    variables: [title]
    frontmatter_defaults:
      title: "{{var.title}}"
```

```sh
norn --vault notes vault reload
norn --vault notes new --as capture --var "title=Spring Launch" --dry-run
```

```text
Reloaded "notes". The changed schema was activated. The vault uses default settings.
Preview for notes. Nothing written.

  + create document  Inbox/spring-launch.md      "---\ntitle: Spring Launch\n---\n"

1 change
```

Two titles can give one path: `Spring Launch` and `Spring launch!` both give
`Inbox/spring-launch.md`. If that note exists, the command exits 22 and writes
nothing. It does not add a number.

## Write saved plans again

Norn refuses a MigrationPlan v2 file. Translate its operations by hand into an
operations plan, in JSON or YAML. These two files make the same change. The
first is `operations.json`:

```json
{
  "plan": "operations",
  "vault": {"by": "name", "name": "notes"},
  "operations": [
    {"kind": "str_replace",
     "fields": {"path": "tasks/b.md", "old_str": "# B", "new_str": "# B\n\nFirst line.\nSecond line."}},
    {"kind": "set_frontmatter",
     "fields": {"path": "tasks/b.md", "field": "reviewer", "value": null}}
  ]
}
```

The second is `operations.yaml`. `|-` keeps the line breaks inside the text and
none at its end:

```yaml
plan: operations
vault: {by: name, name: notes}
operations:
  - kind: str_replace
    fields:
      path: tasks/b.md
      old_str: "# B"
      new_str: |-
        # B

        First line.
        Second line.
  - kind: set_frontmatter
    fields:
      path: tasks/b.md
      field: reviewer
      value: null
```

The value `null` keeps the field and empties it. To delete the field, use
`remove_frontmatter`.

Give the plan as a file or on standard input, where Norn expects JSON unless you
say otherwise:

```sh
norn apply operations.json --dry-run
norn apply operations.yaml --dry-run
norn apply - --dry-run < operations.json
norn apply - --input-format yaml --dry-run < operations.yaml
```

A plan that Norn returned from a preview is different: **it stays JSON**. Take
`.report.plan` whole, and do not edit, sort or convert it:

```sh
norn apply operations.yaml --dry-run --format json > preview.json
jq '.report.plan' preview.json > plan.json
norn apply plan.json --yes
```

[Write operations in JSON or YAML](cli.md#write-operations-in-json-or-yaml) lists
what YAML input may hold.

## Move agents and MCP clients

**Do not only remove the `vault.` prefix from a tool name.** `vault.repair`
planned and wrote nothing. Without an approval, `repair` writes immediately, with
no preview. With one, it writes only if the plan is still the one that was
reviewed. The read-only tool is now `preview`, with the name of the write tool in
`action`.

| Workflow | Legacy tool | Tools here |
|---|---|---|
| Plan a repair, write nothing | `vault.repair` | `preview` with `action` `repair` |
| Write a repair that a person approved | | `repair` with the same arguments and `approve` |
| Repair without a review | | `repair` without `approve` |

### Change the client's tool grants

Norn does not limit a client. Every client with a valid token can call every
tool, so the limit belongs in the client's or the gateway's list of allowed
tools.

- **For a client that only plans**, allow `preview` and the other read tools it
  needs, such as `find`, `get`, `validate`, `vault_list` and `help`. Allow none of
  the ten that write: `apply`, `set`, `edit`, `new`, `move`, `delete`,
  `rewrite_wikilink`, `repair`, `init` and `vault_migrate`. Allow none of
  `vault_register`, `vault_unregister`, `vault_set`, `vault_reload` and
  `vault_rebuild` either.
- **For a client that also writes**, allow the write tools it needs, and have the
  client ask a person before each call.

In `tools/list`, `preview` and the read tools carry `readOnlyHint: true`, and
the others `false`. [Groups and hints](mcp.md#groups-and-hints) lists them all.

A client without `repair` does not see the description of its arguments. `help`
gives a working example: call it with `{"topic":"repair"}`. The topics `edit` and
`control` do the same for `edit`, `set`, `init` and `vault_migrate`. A preview
with a wrong argument writes nothing. For a name it does not know, the error lists
the names that the write tool takes. Leave `mode` and `approve` out of a preview,
although that list holds them.

### Repair with an approval

Call `preview`:

```json
{
  "action": "repair",
  "arguments": {
    "vault": {"by": "name", "name": "notes"},
    "severity": "error",
    "threshold": "declared"
  }
}
```

The answer lists every change in `structuredContent.report.review`:

```json
{
  "approval": "a1_…",
  "changes": [
    {"change": "set_frontmatter", "field": "status", "value": "todo",
     "paths": ["tasks/a.md", "tasks/b.md"], "fixes": [{"confidence": "declared"}]}
  ],
  "repair": {"skipped": [{"reason": "no_declared_fix", "count": 1}], "remaining": 0, "advisories": 2}
}
```

Show the changes and any `warnings` to the person who decides. After approval,
call `repair` with the same arguments and the approval:

```json
{
  "vault": {"by": "name", "name": "notes"},
  "severity": "error",
  "threshold": "declared",
  "approve": "a1_…"
}
```

Norn plans again, and writes only if the plan and its warnings are the ones that
were reviewed. `report.wrote` lists the files.

If the vault changed so that the plan is another one, the call fails with
`vault/approval-refused` and **no file changes**. For example, a third task
without a `status` appeared after the preview. Here the error holds a new review
in `error.detail.fresh.review`, with an approval of its own:

```json
{
  "code": "vault/approval-refused",
  "fresh": {
    "gave": "review",
    "review": {
      "approval": "a1_…",
      "changes": [
        {"change": "set_frontmatter", "field": "status", "value": "todo",
         "paths": ["tasks/a.md", "tasks/b.md", "tasks/c.md"], "fixes": [{"confidence": "declared"}]}
      ],
      "repair": {"skipped": [{"reason": "no_declared_fix", "count": 2}], "remaining": 0, "advisories": 2}
    }
  }
}
```

Review it as a new change. An agent must not send the new approval by itself.
When `fresh.gave` is `refusal` or `nothing_to_change`, there is no new review and
nothing to approve.

Norn compares with the changes it has received. A note saved a few milliseconds
before the write, or during it, can be missed. Where that matters, [require which
notes match](cli.md#guard-a-write-with-the-notes-that-match): a note saved and
closed before the write was sent is then always counted. One saved during the write
can still be missed, and so can one that the operating system does not report, such
as a note another machine saves to a shared folder under `--watch native`.

[Reviews and approvals](approvals.md) is the full contract, and
[After a lost reply](mcp.md#after-a-lost-reply) says when to send a call again.

## Switch to the real vault

Go through this list on the copy first:

- `describe` shows every rule you meant to keep.
- `find` lists the notes you expect, and `count` gives the number you expect.
- `validate` reports the findings you expect, and no others.
- The preview of every bulk write lists the notes you expect.
- No script, service or client still uses `NORN_ROOT`, `--not-in`,
  `--format paths`, `--skip-reason`, or `--text` for a body search.
- Each client's list of allowed tools holds only what that client needs.

Then make the change on the real vault:

1. Stop legacy Norn and the agents that use it.
2. Back up the vault.
3. Install this Norn for daily use, as [the transition from legacy
   Norn](install.md#the-transition-from-legacy-norn) describes. Work in a new
   shell, without the lines you exported for the rehearsal.
4. Copy the new `.norn/schema.yaml` into the vault, and register the vault. If you
   registered the copy with `--schema FILE`, put that file where it will stay
   instead, and register the vault with `--schema` and its path.
5. [Check the vault](#check-the-converted-copy) as you checked the copy.
6. Preview the edits to notes that you tried on the copy, such as converted
   links, and apply them.
7. Connect the agents.

Norn does not touch `.norn/config.yaml`. Keep it until you no longer need legacy
Norn, then [remove the legacy files by
hand](install.md#clean-up-legacy-files-by-hand).

## What stays retired

These have no replacement beyond the recipes on this page: `NORN_ROOT`, lookup of
links by alias, `--not-in`, `--format paths`, `--skip-reason`, MigrationPlan v2,
and one field name with two types. This release cannot search the body for an
arbitrary piece of text either.
