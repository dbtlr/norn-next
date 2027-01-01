# Norn CLI guide

[Build Norn](../README.md#try-it-on-your-vault) before you start.
For agent tools and connection settings, see the [MCP guide](mcp.md).

## Register a vault

Register a vault directory under a name and check its status. A vault command
starts this channel's host in the background when none is running, and the
host exits after 30 minutes without requests. To keep a host in a terminal
instead, run `norn serve` first.

```sh
norn vault register ~/notes --name notes
norn vault list
norn vault status --vault notes
```

`vault resolve` shows which registration contains the working directory, or
the name the host suggests for it. `vault set` changes a registration's root,
schema file or watch backend, `vault reload` activates edited control files
(`--dry-run` only validates them), `vault rebuild` builds a vault's index
again from its documents, and `vault unregister` removes a registration
without touching its documents. The vault's audit history stays as an
[archive](#archived-audit-histories). `vault status` without
`--vault` summarizes every registration.

`vault set`, `vault unregister` and `vault rebuild` work on a vault that a
read left attached:
the host detaches it first. Routine work the host does on its own, such as a
watcher poll, a maintenance pass or taking in an edit, does not stop them:
they wait up to five seconds for it to end. They stop with `host/entry-held`
(exit 24) while a request is in flight, while a job such as an attach, a
rebuild, a recovery, an apply or a reload runs on the vault, in the moment an
attach that withheld the vault or failed is still ending, when routine work is
still running after five seconds, or when an idle detach the host had already
begun does not finish within five seconds. The message names which.
Retry once that work has finished, or once more after routine work or a
detach that did not finish.

### Set what the audit history stores

Norn's [audit history](audit.md) stores metadata by default and keeps it
forever. Two flags of `vault set` change that for one vault on this machine:

```sh
norn vault set --vault notes --audit-detail full
norn vault set --vault notes --audit-detail metadata --audit-max-age 365
norn vault set --vault notes --audit-max-age off
```

`--audit-detail full` also stores the whole text of each note a later change
touches. `metadata` stores no field value and no note text. `--audit-max-age`
takes a number of days from 1 to 36500, or `off`. The answer and `vault status
--vault NAME` show the settings in force and the history's ID, which names its
directory under `audit/` in Norn's data directory.

The settings are in the registry file, not in the vault, so nothing a vault
holds or syncs can change them. A change detaches nothing and makes no saved
plan stale. The two flags go in a command of their own: with `--root`,
`--schema`, `--default-schema` or `--watch` the command exits 2 and changes
nothing.

An age limit deletes. The host removes the records past it in the background,
soon after you set the limit and then about once an hour, whether or not the
vault is in use. Raise or remove the limit to keep the records that are not
deleted yet. A record of a change that is still open is never deleted. The
history's file does not get smaller: Norn overwrites deleted records and uses
the space again. Rarely, a copy of part of a deleted entry, such as a path,
stays in unused space of the file until that space is used again.

Once the vault has a history, a change of these settings or of the root is
marked there first. If the history cannot take the mark for a cause that can
pass, such as a full disk, nothing changes and the command stops with
`host/audit-unavailable` (exit 25, or 24 while something holds the history). A
damaged, lost or newer history does not hold the change back. The answer then
warns that the change has no mark.

### Select a vault by directory

When you select a vault by directory, the command keeps the registration the
host found, even if it reconnects. If the name now refers to a different
registration, the command stops with `host/registration-changed` (exit 22).
Check `norn vault resolve` in the same directory before trying again.
An explicit `--vault NAME` selects the registration currently serving that name.

## Set up a vault

**If the vault was used with legacy Norn, its `.norn/config.yaml` is not
imported**, and no command says so. `init` creates a starter that declares no
rules. [Move a vault from legacy Norn](migration.md) shows how to convert the
rules and check the result on a copy before you register the vault.

`norn init` gives a vault a starter schema at `.norn/schema.yaml`. The starter
declares nothing and lists each frontmatter field the documents carry as a
comment. Next, have your agent turn those commented hints into declarations.
An existing schema, or a schema file named at registration, is never written.

```sh
norn -C ~/notes init --dry-run
norn -C ~/notes init --yes --name notes
norn --vault notes init
```

In a directory no registration contains, `init --dry-run`, or `init` without
a terminal, prints a setup preview and exits 0. It shows the directory, the
suggested name and the exact command to run, and states that the schema has
not been evaluated. Nothing is registered or written. `--yes` registers the
directory under `--name`, exactly, or under the suggested name, then creates
the starter and reports the name used. At a terminal, `init` asks once for
the name after explaining that accepting registers the directory and creates
the starter if none stands. An empty answer declines with exit 5 and changes
nothing. The directory must already exist.

If setup fails after registration, the result keeps the original registration
report. If the host says that registration changed or disappeared, run
`norn vault resolve` in the original directory to check what it belongs to.
The CLI omits the retry command in that case. Other definite refusals can
include a retry command that preserves an explicit `--yes`.
The command targets the current registration by name. If that name may
have moved, check the root with `norn vault list` before retrying.
If the reply is lost, the original write can still finish. Check
`.norn/schema.yaml` before deciding whether to try again. Running the command
again is safe: where the starter was written, it answers that a schema already
stands. In JSON and JSON
Lines modes, stdout retains the completed registration and stderr carries
the single error diagnostic.

For a registered vault, `init` follows the preview and approval rules below.
Confirming applies the starter shown. If the documents' fields or the
registration changed meanwhile, the host refuses instead of writing a new
starter. After writing, the host reloads the vault; a refused reload is
reported beside the written schema, with the `vault reload` command.

### Keep paths out of the vault

List vault-relative globs under `paths.exclude` in the schema to take
places out of the vault, such as an archive, private notes or large
attachments:

```yaml
version: 1
paths:
  exclude: ["archive/**", "private/**", "**/*.pdf"]
```

A document or file at a matching path, or beneath a matching folder, is
not part of the vault. Norn does not index, search, validate or resolve
links to it, and no write changes it. A plan that names it, or that would
create or move a document into it, is refused. A link from an included
document can therefore break or resolve to another target, though
Obsidian still opens the excluded file. The globs use the same syntax as
`paths.ambiguity_ignore`: `*` and `?` stay within one path segment, `**`
spans segments, and matching compares whole segments. Unlike
`paths.ambiguity_ignore`, which always ignores case, an exclusion ignores
ASCII case only where the vault's filesystem does. Because a path is also
excluded when a folder above it matches, `drafts/*` keeps out everything
beneath `drafts`, but not the folder itself. A glob with an empty
segment, or a `.` or `..` segment such as `./archive/**`, is refused.
Run `norn vault reload` after editing the schema: the vault is read again
under the new exclusions, in both directions.

`paths.ambiguity_ignore` is narrower: its documents stay in the vault and
only stop counting as candidates for a short link. A schema rule's
`exclude` only takes documents out of that one rule.

### Exempt templates from validation

List vault-relative globs under `paths.validation_exempt` to keep documents
in the vault without judging them, such as templates that hold placeholders
and leave required fields out on purpose:

```yaml
version: 1
paths:
  exclude: ["archive/**"]
  validation_exempt: ["templates/**"]
rules:
  meeting:
    match: { frontmatter: { type: [meeting] } }
    required: { date: }
```

A document at a matching path, or beneath a matching folder, stays indexed,
searchable, countable, editable and a link target. Norn does not report the
schema rule, field type, undeclared tag or link findings it would raise,
so they stay out of `validate`, summaries, finding filters and `repair`, and
`new` or `edit` there needs no `--force` for them. A link from another
document to an exempt one is judged as usual, except that [the exempt note's
type](#check-the-type-of-the-note-a-field-links-to) is not checked. Norn still reports a document
it cannot read and frontmatter it cannot parse, and refuses a write that
would cause either. A document moved out of an exempt place is judged where
it lands, even when its bytes are unchanged: a move into a folder whose rule
requires a field the document lacks is refused unless forced.

The globs use the `paths.exclude` grammar and matching, and a path both
lists match is excluded. `paths.exclude` takes a place out of the vault
altogether, while a schema rule's `exclude` only spares a document that one
rule. Run `norn vault reload` after editing the schema; a reload that
changes only the exemption re-judges the stored documents without reading
the vault again.

## Read documents

Select a registered vault by name or run inside one. `-C DIR` selects the
vault containing `DIR`. Use `describe` to inspect the available fields,
`find` to list matching documents, `get` to read a document’s fields, a
section or a block, and `cat` to print [a whole file](#print-a-whole-document).

```sh
norn --vault notes describe --facets observed_field
norn --vault notes describe --facets folder
norn --vault notes find --type note --col status --limit 20
norn --vault notes get 'projects/plan#Next steps'
norn --vault notes get projects/plan --collection links --limit 10
norn --vault notes get projects/plan budget timeline --col status
```

`describe --facets folder` lists the folders that directly hold a Markdown
document the vault includes, each once, in byte order, with the vault root as
`.`. It reports what stands in the vault, not where the schema lets documents
stand: a rule's `allowed_paths` and a creation rule's target are declared
placement, which `describe --facets rule` and `--facets creation_rule` report,
and the two can differ. A folder with only other files, with notes only in its
subfolders or with nothing is not listed. A folder under `paths.exclude` is
not listed, and one under `paths.validation_exempt` is. The list is read from
the stored paths, independent of any schema rule or document type, and follows
a created, moved or deleted note once it is indexed. The kind is never part of
a `describe` without `--facets`. Page with `--limit` and `--cursor` as for any
facet.

A `--cursor` continues only the query that printed it: the same filters,
`search` text and `--min-score`, `validate` and `repair` selection, `count --by`
keys and `describe --facets`. Another query is refused (exit 2,
`request/cursor-not-taken`), and so are the same filters that reach the host in
another order. Run it again without `--cursor` to start from the first page.
`--limit` and `--col` can change. Another `--sort`, or a search ranked another
way, is refused as an order that changed. A cursor from an earlier version
records no query, so repeat the query with care.

After `find`, `count`, `search` or `validate`, write `--FIELD VALUE` or
`--FIELD=VALUE` for equality. For example, `--type note`, `--type=note`,
`--eq type:note` and `--where type=note` all select the same documents.
Repeat filters to require every one. A field is known when the schema
declares it, a schema rule names it or a note carries it. For example,
`--missing owner` lists the notes without the `owner` a rule requires, even
before any note has one. `--missing` also matches a note holding the field as
null, such as a blank `status:` line, and `--has` excludes it, as a required
field rule does. Empty text, an empty list or map, `false`, `0` and the text
`"null"` are values. When a note's frontmatter block cannot be read, because
Norn cannot parse its YAML (an integer past 64 bits included), it never closes
or it is too large, Norn cannot tell what its fields hold: neither `--missing`
nor `--not-eq` finds the note, and `validate` reports it. An unknown field
returns an unsatisfied answer (exit 3). A missing value exits 2 before any
request. Attach values that start with a hyphen, as in `--status=-draft`.

Command and global options take precedence. Use `--eq tag:work` for a field
named `tag`, `--eq on:VALUE` for a field named `on`, `--eq contains:x` for a
field named `contains` (likewise `starts-with`, `ends-with` and `tag-exact`) and
`--eq fields:x` for the reserved name `fields`. On `validate`, `--field` and
`--target` [select findings](#select-findings-about-one-field-or-link), so
compare fields of those names with `--eq field:x` and `--eq target:x`. Use `--where` for names
containing a colon. Only `--where` reads brackets as a list.
For `set` and `repair`, use explicit filters such as `--eq` and `--where`.

On a field the schema declares as a link (`type: link`), name the link bare or
bracketed: `--eq project:beta` and `--eq 'project:[[beta]]'` select the same
notes. The same holds for `--project beta`, `--where project=beta`,
`--where 'project=[[beta]]'`, `--not-eq`, a list such as
`--where 'project=[beta,gamma]'`, and the `eq`, `not_eq` and `in` predicates
over MCP. In a list, write a bracketed item in double quotes, as in
`--where 'project=["[[beta]]",gamma]'`. A `--where` value that is one
`[[...]]` is that text, not a list, unless the link's text starts with a
double quote or holds a square bracket; write such a link with `--eq`.

The link is compared as written, ignoring display text: `beta` equals
`[[beta|Beta]]`, and `beta#Plan` equals `[[beta#Plan]]`, but `beta` differs
from `Beta`, `beta.md`, `beta#Plan` and `projects/beta`, even where they lead
to one note. To find every link that resolves to a note, in frontmatter or
body, use `--links-to`, which takes a resolution target. A value that names no
link, such as `[[beta` or an empty value, is refused with
`vault/unreadable-bound` (exit 2); `--where` refuses `[[beta` first, as a
malformed list (also exit 2). Text fields and undeclared fields compare
the value literally, so `beta` and `[[beta]]` stay different there.

Use `--starts-with`, `--ends-with` and `--contains` to match part of a
frontmatter value, as `FIELD:VALUE`:

```sh
norn --vault notes find --starts-with tags:release:
norn --vault notes find --ends-with 'title:(draft)'
norn --vault notes count --contains title:50% --by status
```

The value splits at the first colon, so the first example finds items of `tags`
that begin `release:`. A list matches when any one item does, and the note is
listed once. Upper and lower case differ, and every character matches itself:
`%`, `_`, `*`, `?`, `[` and `\` are not wildcards. Text and dates match as the
note writes them. An unquoted number or boolean matches in its normalized
spelling: `version: 1.10` is read as `1.1` and `done: True` as `true`, so
`--starts-with version:1.10` misses that note. Quote the value in the note, as
in `version: "1.10"`, to keep its spelling. A note without the field, or with
it null, never matches. An empty value exits 2, because every value contains it; use
`--has FIELD` for any value.

On a field declared `type: link`, these read the link's target and its
`#heading`, without the brackets or display text: `--starts-with project:be`
finds `[[beta|B]]` and `[[beta#Plan]]`, and `--ends-with project:beta` finds
`[[projects/beta]]`. A value holding `[`, `]` or `|` is refused with
`vault/unreadable-bound` (exit 2). A value in the note that is not a link never
matches.

These filters read frontmatter only. To search a note's text, use
[`--matches`](#search-for-words-and-prefixes).

Use `--on FIELD:YYYY-MM-DD` to list the notes with a date in a field on one
calendar day. The date can have any time of day, or none:

```sh
norn --vault notes find --on due:2026-12-21
norn --vault notes find --on due:today
```

The day is the one written in the note. Norn does not convert the time zone.
A note with `due: 2026-12-21T00:30:00+02:00` is on December 21. The same
instant written as `2026-12-20T22:30:00Z` is on December 20. `--eq`,
`--before` and `--after` still compare the instants on a field declared
`date`.

The field does not have to be declared a date. Only real dates match, so
`2026-02-30` and `2026-12-21 maybe` are on no day. A list matches when one of
its values is on the day. A malformed day in the command exits 2 before any
request.

`today` is the local date where `norn serve` runs, which can differ from yours
when the host is on another machine. It keeps the date of the first page: a
`--cursor` from `--on due:today` continues that day after midnight. A cursor
from a request without `today` is refused with it (exit 2). A plan you reviewed
changes the notes it lists, whatever the date is when you apply it.

`--tag` matches a tag and every tag nested under it, ignoring case, as
[Obsidian’s nested tag search](https://help.obsidian.md/tags#Nested%20tags)
does. Use `--tag-exact` for the complete name only. Omit the leading `#`.

```sh
norn --vault notes find --tag area
norn --vault notes find --tag-exact area
```

`--tag area` finds notes tagged `#area`, `#Area/Work` or `#area/work/client`,
but not `#area51` or `#subarea`. `--tag-exact area` finds only the notes tagged
`#area`. Accents count, so `cafe` does not find `#café`. A note carrying several
of the tags is listed and counted once, and `count --by tag` still groups by
each complete tag. Over MCP, use the `tag` and `tag_exact` predicates.

`set` and `repair` select notes the same way: `norn set --tag area` also changes
notes tagged only `#area/work`. Use `--tag-exact area` to leave those out, and
check the notes the preview lists before you approve it.

Use `--col field:body` for a frontmatter field named `body`. The built-in
`--col body` selects document text. When a body or nested collection is
truncated, `records` and `table` show its full size.

Page one collection with `get --collection`, `--limit` and `--cursor`. A
cursor belongs to the note and collection that produced it, under any name
for that note. For another note, or after a rename, the command exits 2 and
names both paths. Run it again without `--cursor` to start from the first
page.

### Read several documents at once

Name up to 100 targets to read them in one request, from one state of the
vault:

```sh
norn --vault notes get projects/plan budget timeline --col status
norn --vault notes get 'plan#Next steps' 'budget#Totals' 'log#^decision'
```

The answer has one result per target, in the order you named them. A target
named twice is answered twice. Each result shows the target as you wrote it and
the path it matched, so a short name that matched a note in another folder is
visible. While a vault is first being indexed, a request for several targets
waits until every note’s structure is indexed, where a single target can be
answered sooner.

A target that matches no note, or more than one, says so in its own place, and
the other results are still returned. An ambiguous one lists its candidates.
Either makes the command exit 3, even when every target failed, and so does a
heading or block a note lacks. A single target that matches no note, or more
than one, is refused instead, with exit 21 or 22.

`--col` applies to every note. A note whose file Norn cannot open shows its
fields as unknown with the reason, while a readable note without the field shows
it as absent. A note that is not UTF-8 is not indexed, so its target matches no
note. `validate` names it. A target naming a heading or a block takes no `--col`, so read those in
a request without columns. `--collection`, `--limit` and `--cursor` page one
note, and are refused with several targets (exit 2).

Each body is cut at 64 KiB, as for one note. One answer holds at most 8 MiB of
body text in all, `body` columns and named sections together, counted in the
order of the results and then of the sections. Past that, later bodies are cut
further, to nothing if need be. A cut body always states its full size.

In JSON the report has `"shape":"targets"` and a `results` list. Each entry
carries its `target` and a `result` of `record`, `section`, `block`, `missing`
or `ambiguous`. With one target the report keeps its single-document shape.
JSON Lines writes one row line per result, then the metadata line.

### Read named sections

Add `--section` to read the text under a heading in each note, beside the
columns you name:

```sh
norn --vault notes get projects/plan budget --col status --section Risks --section "Next steps"
```

Each `--section` is one whole heading, taken as written, commas included. Repeat
it for up to 20, with one note or several. Each note shows one entry per name, in
your order. Without `--col`, a note shows its path and the sections alone.

A name matches as the heading in `note#Name` does, and the section runs to the
next heading at its level or above, nested headings included. There is one
difference: where several headings match, the entry is `ambiguous` and says how
many, while `note#Name` reads the first. To read a later one, use its slug, such
as `day-1`, which `--collection headings --format json` lists. A heading whose
own text is `day-1` is matched before that slug, so check the heading the answer
shows.

A missing or ambiguous heading is said in its own place, everything else is
still returned, and the command exits 3. A note Norn cannot open shows each
section as unknown with the reason. A target that matches no note, or several,
behaves as above and carries no section entries.

A request with `--section` takes no target naming a heading or a block, and no
`--collection` (exit 2).

In JSON a note's record carries `sections`, a list whose entries have the
`section` name and a `result` of `section` (with `heading` and `body`),
`missing` or `ambiguous` (with `total`). The list is left out when you name no
section.

### Print a whole document

`cat` prints one document exactly as its file holds it, comments, line
endings and a missing final newline included:

```sh
norn --vault notes cat projects/plan
norn --vault notes cat projects/plan > plan.md
```

It takes the place of `get --format markdown` in the earlier Norn line. `get`
stays a structured read, whose body can be cut to fit a row.

Name the document as you would for `get`. A target naming a heading or a
block is refused (exit 2), because `get` reads those. Standard output holds
the file’s bytes and nothing else, so the command takes no `--format`, and
messages go to standard error. Printed to a terminal, control characters in
the document reach the terminal unchanged.

The vault’s index decides which document the name means. The text then comes
from the file as it stands when the command runs, so it can be newer than
what `find` and `get` answer. While a vault is first being indexed, `cat`
waits for it to be ready.

`cat` prints no hash. To [guard a later write](#guard-a-write-with-the-content-hash)
with the text it printed, make the token from those bytes: `sha256:` and
their SHA-256 in lowercase hex.

```sh
norn --vault notes cat projects/plan > plan.md
echo "sha256:$(sha256sum < plan.md | cut -d' ' -f1)"
```

On macOS, use `shasum -a 256` in place of `sha256sum`. The write is then
refused unless the file still holds exactly the bytes you printed. Don’t pair
`cat` with a token from `get --col content_hash`: that token is the hash of
the indexed file, read at another moment, so it can match text `cat` never
showed you.

`cat` waits out a save in progress. It reads the file once it has stood
unchanged for 50 ms, or 200 ms if it is empty, and refuses it as `changed` if
the wait would pass half a second. A program that saves in place and pauses
part-way for longer than the 50 or 200 ms can still have its file printed
part-written. A token made from the printed bytes then refuses your write
once the save completes.

Norn never shortens a document to fit. When it can’t print one, standard output
stays empty and the error is `vault/source-refused` with one of these reasons:

| Reason | Exit | What it means |
|---|---|---|
| `excluded` | 21 | `paths.exclude` keeps the place out of the vault. |
| `missing` | 21 | The document is in the index and its file is gone. |
| `not_a_file` | 21 | A symbolic link, a folder or a special file stands at its path. |
| `too_large` | 23 | The file is over 8 MiB (8,388,608 bytes). The error gives its size and the limit. |
| `changed` | 24 | The file was still changing after the wait, or changed while it was read. Run the command again. |
| `permission_denied` | 25 | The host may not read the file. |
| `unreadable` | 25 | Reading the file failed. |
| `not_utf8` | 25 | The file is not UTF-8 text, so it can’t be returned exactly. |

A name that matches no document is `vault/unknown-target` (exit 21), as for
`get`. To learn why the index holds no document at a path, give the path from
the vault root, such as `archive/old.md`. A file there that is excluded,
unreadable, over the limit or not UTF-8 is refused with that reason; anything
else stays `vault/unknown-target`. Put a slash first, as in `/archive/old.md`,
when a document of the same name stands in another folder: without the slash
the name matches that document, and `cat` prints it. `missing` and
`not_a_file` are reported only for a document the index still holds. A
document under `paths.validation_exempt` prints like any other.

### Guard a write with the content hash

Ask `find` or `get` for the `content_hash` column, then require that token
when you write. The write is refused if the file changed after the read.

```sh
norn --vault notes get projects/plan --col content_hash --format json
```

The token is `sha256:` and 64 lowercase hex digits, the SHA-256 of the
file’s exact bytes. It covers frontmatter, body and line endings, whatever
other columns you ask for and however much of the body a row shows. It comes
from the index the row came from, so a file that changed since it was
indexed refuses too. Pass it as a condition on `new`, `set`, `edit`, `move`,
`delete` or `rewrite-wikilink`, with the document’s full path. Put the token
you read where this example has its placeholder value:

```sh
norn set --vault notes projects/plan.md --set status=done --dry-run \
  --condition '{"condition":"content_hash","path":"projects/plan.md","hash":"sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"}'
```

When the write is refused, read the document again and decide whether your
change still applies.

Over MCP and the native route, a `cat` report carries the same token for
exactly the text it returns. It comes from the file, not the index.

A row for a document Norn can’t read says `unknown` with its reason instead
of a token. `find`, `get` and `search` return the hash only when you name the
column or pass `--all-cols`. A frontmatter field named `content_hash` stays
available as `--col field:content_hash`.

Hashes from the earlier Norn line are BLAKE3. They aren’t interchangeable
with these tokens, so read a new one before you guard a write.

### Guard a write with the notes that match

A content hash guards one file you already know. It can’t tell you that a
second note now claims the same id. For that, require the exact set of notes
that match. This write goes ahead only while `projects/plan.md` is the one
note named `plan`:

```sh
norn set --vault notes projects/plan.md --set status=done --dry-run \
  --condition '{"condition":"match_set","match":{"by":"stem","stem":"plan"},"expected":["projects/plan.md"]}'
```

`expected` lists every matching path in any order. An empty list means that
no note matches yet. `match` takes one of three forms:

| `match` | Notes it matches |
|---|---|
| `{"by":"fields","eq":[{"key":"id","value":"T-41"}]}` | Notes that hold every listed value, read as `--where id=T-41` reads it. Declared types, link fields and tags compare the same way. |
| `{"by":"stem","stem":"T-41"}` | Notes with this filename without `.md`, in any folder. Letter case is ignored, as it is for a link. |
| `{"by":"created_stem","operation":"new-task"}` | Notes with the filename that a create operation takes once its path is filled, `{{seq}}` included. `operation` is the create’s `id` in the same plan. Leave it out to mean the operation that carries the condition, as with `norn new`. |

Norn judges the set as the vault stands before the plan writes, so don’t list
a note the plan creates. One condition guards the whole plan. Each preview
checks it, and each apply checks it again before the first write, whether you
send operations or a reviewed plan. On a mismatch nothing is written and
`--force` doesn’t help. `error.detail.checks` holds a `match_set_differs`
entry with the `expected`, `found`, `missing` and `unexpected` paths. Each
lists the first five with the true `total`. The fresh plan in the refusal
keeps the condition.

When you resend a resolved plan that was interrupted, changes the plan itself
already made don’t count as a mismatch. Another writer’s note still does.

A few limits are worth knowing:

- **A note saved and closed before you send the apply is always counted.** Norn
  waits until it has received every change made before the apply arrived, and only
  then plans it. To know how far it has received, it makes an empty hidden file in
  the vault’s root, named `.norn-received-…`, and removes it again. That is over
  in milliseconds, or after a scan or two in a vault watched by polling. Reads go
  on meanwhile. Other writes to the vault, and changes of its registration, queue
  behind it.
- The wait ends after five seconds at most. If Norn has not received the changes
  by then, the apply is refused as `match_set_unknown` and nothing is written.
  Send the plan again. A vault watched by polling (`--watch poll`) can be too
  large to scan in that time, and then refuses such an apply every time.
- A vault whose root takes no new file refuses every apply with this condition,
  even one that would write only in a folder below it. The root can be read-only,
  or its disk full. `detail` gives the reason.
- **The promise ends with the notes saved before you sent the apply.** Norn doesn’t
  lock the folder against other programs. Just before its first write it looks for
  new changes once more. A change to any `.md` file that it has received by then
  refuses the plan with `match_set_unknown`, even under an excluded path. So does
  any change to a folder, or any other file removed or renamed. Send the plan
  again. **A file saved after that last look isn’t caught, and one saved just
  before it can be missed too.**
- **Norn counts only what the operating system reports.** With `--watch native` it
  doesn’t hear of a note that another machine saves to a shared folder. With
  `--watch poll` it counts one once the file appears on this machine.
- A preview answers from the index, as a read does, so it can miss a change
  saved within the last second or so. The apply checks again.
- A field that no note holds and the schema doesn’t name is refused as
  `match_set_unknown`, so a typo can’t pass as “none yet”.
- A match on fields is refused as `match_set_unknown` while any note’s fields
  are unknown, because that note might match. This covers a note Norn can’t
  read, frontmatter that doesn’t parse, never closes or is too large, a file
  that isn’t UTF-8, a file name Norn can’t use and a folder Norn can’t read.
  `detail` names the first five paths with the true total, and `norn validate`
  says what is wrong with each. **A note under `paths.validation_exempt`
  doesn’t refuse the plan, so a broken one there can still hide a match.**
- A match on a filename doesn’t depend on fields. A note Norn can’t read still
  matches by name, and a file that isn’t UTF-8 doesn’t. A folder Norn can’t read
  could hold a note of that name, so it refuses the plan as `match_set_unknown`
  too, unless it is under `paths.validation_exempt`. An excluded path never
  matches.
- The condition holds for this one plan. It isn’t a rule that keeps a value
  unique.

## Search documents

`search` ranks documents by relevance to a plain-text query. A bare search
uses every available ranking method, just like `--mode hybrid`. The current
`norn serve` build provides full-text search (`--mode lexical`). Requesting
`--mode semantic` requires a host with a vector engine. If the engine is
unavailable, the command reports the refusal.

Use `--no-lexical` or `--no-vector` to exclude a method from the default
selection. Omit `--mode` when using either flag. Search supports the column
options and filters from `find` except `--resolves`. Use `find --resolves` to
list the documents a target names. Passing `--resolves` to `search` returns
the ranked results with an unsatisfied filter and exit 3.

```sh
norn --vault notes search 'release plan' --tag work --col status
norn --vault notes search plan --mode lexical --explain
norn --vault notes search -- -draft
```

Use `--min-score` to set a score threshold, `--limit` to bound the page and
`--cursor` to continue. With `--explain`, a single ranking shows the scoring
method and native score. A combined ranking shows each method's rank and
contribution to the score. Scores, order and cursors stay the same. Over
MCP, set `explain` to `true` in the `search` arguments.

### Search for words and prefixes

`--matches` selects the notes whose text holds a word, on `find`, `search`,
`count`, `validate`, `set` and `repair`. End the word with `*` to match every word
that begins that way:

```sh
norn --vault notes find --matches needle
norn --vault notes find --matches 'need*'
```

Take one note with the text "A needle in the text." and another with "Many
needles here." The first command finds the first note, and the second finds
both.

**It matches words, not pieces of text.** `--matches need` finds neither note,
because no word there is `need`. `--matches 'eedl*'` finds neither, because no
word begins with `eedl`. Norn has no filter for the middle or the end of a word
in the body. For part of a frontmatter value, use
[`--contains`](#read-documents) and the filters beside it.

- The text is the headings and the body, code blocks and comments included. It is
  not the frontmatter or the file name.
- Upper and lower case are the same. Accents on most Latin letters are ignored:
  `cafe` finds `Café`. Accents in other scripts can count, and letters such as `ł`
  and `ø` are letters of their own: `lodz` does not find `Łódź`. Search for such a
  word as it is spelled.
- A word is a run of letters and digits. Some symbols, including some emoji, count
  as letters too. `foo_bar` is the two words `foo` and `bar`. Text written without
  spaces, as in Japanese, is one word up to the next space or punctuation mark.
- Several words must all be in the note, in any order. For a phrase, add double
  quotes inside the shell's quotes: `--matches '"release plan"'`.
- `OR` and `NOT` in capitals combine words: `--matches 'release NOT draft'`.
- Put a term that holds punctuation in double quotes too, as in
  `--matches '"e-mail"'`. Without them, the command can exit 3 and say that the
  query is malformed.

The text you give to `search` itself is plain text. There, `*`, `OR` and double
quotes have no special meaning, so `norn search 'need*'` looks for the word
`need`.

## Count documents

Omit `--by` to count matching documents. Repeat it to group by multiple
keys. Use `--by tag` for vault tags and `--by field:tag` for a frontmatter
field named `tag`.

```sh
norn --vault notes count --by status
norn -C ~/notes count --by status --type=article --format json
```

Repeat `--where KEY=VALUE` to require every filter. Use a nonempty,
comma-separated list to match any listed value, as in `--where 'status=[draft,review]'`.
Bare list items are trimmed. Double quotes preserve spaces and commas, as in
`--where 'title=["Smith, J.","Jones, A."]'`. Double-quote the whole value for
literal brackets (`--where 'status="[draft]"'`), or use `--eq 'status:[draft]'`.
Values such as `001` and `true` pass to the host as text.

When no vault contains the selected directory, `count` exits 21 and prints
setup guidance. The `vault resolve` lookup itself succeeds and suggests a name.
A directory at or under the recorded root of a registration whose root cannot
be found (missing, removed, or beneath a directory the host may not search) is
not unregistered: the command and
`vault resolve` exit 25 with `vault/root-unavailable`, name the registration
and its root, and give no setup guidance or suggested name. A root that exists
but cannot be listed still resolves as registered; `norn doctor` reports what is
wrong with it.

`records` and `table` quote text. Two unquoted groups come first and hold the
documents with no value to group by:

- `(missing)` counts the documents without the field or with it null, the same
  ones `--missing FIELD` finds. Under `--by tag` it counts documents with no tag.
  Neither counts a document whose frontmatter block cannot be read.
- `(no usable value)` counts the documents holding only something else, such as
  an empty list, a map, a list of nulls or a value that cannot be read as the
  number, boolean or date the schema declares. They are the ones `--has FIELD`
  finds that stand in no value's group.

Empty text is an ordinary value, shown as `""`, and so is the text `"null"` or
`"(missing)"`. An unreadable document is in no group, and one whose frontmatter
block cannot be read is in no field's group. A document with several values can
appear in several groups, so adding the counts can overstate the number of
documents.

Use `--limit` to bound a page and `--cursor` to
[continue it](#read-documents). With other `--by` keys, or the same keys in
another order, the refusal names both groupings.

### Summarize several fields

Several `--by` keys count combinations. Add `--summary` to count each key on
its own instead, with the total, in one request:

```sh
norn --vault notes count --summary --by status --by due --type task --limit 2
```

```text
42 documents matched.

  by status
    (missing)          ··········   2
    (no usable value)  ··········   0
    "open"             ··········  31
    "done"             ··········   9

  by due
    (missing)          ··········  12
    (no usable value)  ··········   1
    "2026-03-04"       ··········   3
    "2026-01-09"       ··········   2
24 more groups not shown. Raise --limit, or list every group with count --by 'due' and the same filters.
Earliest "2026-01-09". Latest "2026-12-31". 2 documents hold something that is not a date.
```

The total counts each document once. Every number comes from the same state of
the vault, and each key's groups are the ones `count --by KEY` gives it alone.

- The two unquoted groups are always shown, even at zero. Tags have only
  `(missing)`.
- Then come the 10 largest groups, or `--limit` of them, largest first. Groups of
  one size keep the order `count --by KEY` lists them in. The summary says how
  many more each key has. `--limit` times the number of keys can be at most 1024,
  and a larger request exits 2.
- A field the schema declares a date shows its earliest and latest date, as the
  notes write them, in the order `--sort` compares dates. A note with a list of
  dates counts with every one. The line also counts the notes holding something
  other than null that is not a date, including those with a date beside it.
  A field that only looks like a date has no range.

A summary covers only the keys you name and needs at least one. It has no next
page, so it takes no `--cursor`. A key named twice is shown once. In JSON the
report has `"shape":"summary"`, `total` and one entry per key in `keys`, with
`groups_omitted` for the groups left out. JSON Lines writes it as one line. Use
`--eq summary:VALUE` for a field named `summary`.

If you used `describe --data` in norn 0.48 for value counts and date ranges,
use `count --summary` and name the fields you need.

### Read a count as JSON

JSON includes the complete answer. A row's `group` has one entry per `--by` key,
tagged `kind`: `{"kind":"value","value":"draft"}`, `{"kind":"missing"}` or
`{"kind":"no_usable_value"}`. With `--format jsonl`, each group gets one
row line and a final metadata line completes the page, even when there are no
rows. Exit 3 means the answer includes parts of the request the host could not
satisfy.
See [CLI outcomes](#cli-outcomes) for the other exits.

## CLI outcomes

| Exit | Meaning |
|---|---|
| 0 | Success, including a query with no matches. |
| 1 | Local runtime or output failure. |
| 2 | Invalid request or command usage. |
| 3 | The report identifies parts of the request the host could not satisfy. This takes precedence over exit 4. |
| 4 | Validation completed and found errors. |
| 5 | The caller declined confirmation. |
| 6 | A plan was interrupted during publication. Inspect the targets that landed. |
| 7 | The outcome of a submitted change is unknown. Inspect the vault or registration before retrying. |
| 20–26 | Unauthorized, missing, conflict, too large, unavailable, operator action needed and defect, respectively. |

A lost reply can leave a write’s outcome unknown. `norn audit` shows whether it
was recorded and what it wrote. To send a write that can be repeated safely, a
client of the wire or MCP sends the preview’s approval with it and, if no reply
comes, [sends the same call again](approvals.md#after-a-lost-reply). A read or preview that
loses its connection returns 24, as does a request that could never reach
the host. See [recovery with a saved plan](#apply-a-saved-plan) and the
[separate installation check exits](#check-compatibility-before-a-version-change).

## Output formats

`--format` chooses how a command prints its result:

| Format | What it prints | Taken by |
|---|---|---|
| `records` | Labelled lines for people. The default at a terminal and in a pipe. | Every command that takes `--format`. |
| `table` | A grid, only when you ask for it. | `find`, `search`, `get`, `count`, `validate`, `describe`, `vault list` and `token list`. |
| `json` | One JSON value. | Every command that takes `--format`. |
| `jsonl` | One JSON value on each line. | Every command that takes `--format`. |

There is no `paths` format. Read the paths from `json` or `jsonl`. A format that
a command does not take is refused with exit 2.

**In a script, read `json` or `jsonl`.** The layout of `records` and `table` is
not a contract and can change in any release. The
[CLI output standard](cli-output.md) shows the layout of each command.

## Validate documents

```sh
norn --vault notes validate --path 'projects/**' --limit 20
norn --vault notes validate --severity error --summary --format json
```

Each page and summary includes `has_errors` for the entire filtered result.
An error on an earlier or later page still counts. Exit 4 means at least one
matching error was found. If the host could only honor part of the request,
the command exits 3 and keeps both the verdict and the unsatisfied parts in
the report. A successful check with no matching errors exits 0.

`--severity` selects one severity and no other: `error` selects errors alone and
`warning` warnings alone. Leave it out to select both. A check of warnings
reports no error, so it exits 0 even where errors stand. To fail on errors, run
`validate` without `--severity` or with `--severity error`.

```sh
norn --vault notes validate --severity warning --summary
```

### Select a whole family of findings

A finding's kind is a family and a name, such as `link/broken`. To select every
kind in a family, write the family, a slash and `*`. Quote it so the shell does
not expand it.

```sh
norn --vault notes validate --kind 'link/*'
norn --vault notes validate --kind 'field/*' --summary
norn --vault notes find --has-finding 'link/*'
```

The families are `directory/*`, `document/*`, `field/*` and `link/*`. A family
works wherever you select findings by kind, and counts nothing twice beside
another family or an exact kind. Findings and summaries always name the kind
itself. No other pattern is accepted: `*`, `link`, `link/` and `link/b*` are
refused like any unknown kind.

A family includes the kinds that later versions of norn add to it. To keep a
selection fixed across upgrades, name each kind with its own `--kind`:

```sh
norn --vault notes validate --kind link/broken --kind link/ambiguous
```

If you filtered by `--code` with a pattern in norn 0.48, such as
`--code 'link-*'`, use `--kind 'link/*'`. Norn 0.48 took comma-separated values
and any glob. Now repeat `--kind` for each value, and the only patterns are the
four families.

### Select findings about one field or link

`--field NAME` selects the findings about one frontmatter field, and
`--target TEXT` the findings about links written to one target:

```sh
norn --vault notes validate --field owner
norn --vault notes validate --field owner --field status --summary
norn --vault notes validate --target 'projects/old plan'
norn --vault notes validate --target '[[old plan#Goals]]' --severity warning
```

These filters judge each finding. Filters such as `--missing` and `--eq` judge
the document it stands in. Take a note that has neither the `owner` nor the
`status` its rule requires, and one broken link:

| Filter | Selects from that note |
|---|---|
| `--field owner` | The missing `owner` alone |
| `--missing owner` | All three findings, because the note has no `owner` |
| `--eq field:x` | Nothing, unless the note has a field called `field` holding `x` |

`--field` selects the `field/*` kinds, and the name must match exactly,
including case. It does not select a broken link or an undeclared tag that the
field holds, because those findings are about the link or the tag. A field the
vault does not know is refused with exit 21 and any similar names. A known field
with no findings is an ordinary empty answer.

`--target` selects every `link/*` finding, and `field/wrong-target-type` by the
link it holds. It compares the link's address, as the finding shows it, and
resolves nothing, so it finds a broken link whose note does not exist.

- `--target gone` matches `[[gone]]`, `[[gone#Part]]` and `[[gone#^id]]`. With
  a `#`, as in `--target 'gone#Part'`, it matches only that whole address.
- Case, folder and extension must match what the note says. `gone` does not
  match `[[Gone]]`, `[[folder/gone]]` or `[text](gone.md)`.
- For a Markdown link, keep any percent-encoding in the path, but write the
  heading or block decoded: `--target 'old%20plan.md#Next Steps'` matches
  `[plan](old%20plan.md#Next%20Steps)`. Write backslash escapes and entities as
  the characters they stand for: `--target 'R&D.md'` matches `[r](R&amp;D.md)`.
- To match others like a finding, copy the `target` of a `link/*` finding, or
  `target_type.link` of a `field/wrong-target-type`. Quote it exactly, including
  any `|`, single bracket or space.
- A whole wikilink works too. `--target '[[gone|Lost]]'` is `--target gone`: the
  brackets and the display text are left out.
- Any other text holding `[[`, `]]` or `](`, such as `[[gone`, is refused with
  exit 2.

Do not copy an address that itself holds `[[`, `]]` or `](`, as the link
`[plan]([[gone]])` does. `--target '[[gone]]'` selects the links to `gone` and
not that one. Select its finding with `--path` and `--kind` instead.

Repeat either option to accept any of its values. Different options must all
match, so `--field project --target gone` selects findings about both, and
`--kind`, `--rule`, `--severity` and every document filter narrow it further. A
comma does not separate values.

In norn 0.48, `--field` returned nothing for a field it did not know, and
`--target` worked differently:

| norn 0.48 | Now |
|---|---|
| `--target a,b` | `--target a --target b` |
| `--target gone` left the heading or block out of the comparison | `--target gone` still matches any heading or block |
| `--target 'gone#Part'` and `--target '[[gone]]'` matched nothing | They match that address, and the same links as `gone` |

### Select links to a missing heading or block

A link whose note exists but lacks the heading or the block it names is one of
two kinds. `[[note#Heading]]` files `link/missing-heading`, and `[[note#^id]]`
files `link/missing-block`. Wherever you select findings by kind,
`link/missing-anchor` stands for both. That covers `--kind` on `validate` and
`repair` and `--has-finding` on any command that filters documents. Naming it
beside either kind counts nothing twice. Findings and summaries always name the
kind itself.

A heading can end in a backslash, as `## Path C:\` does. A wikilink with display
text reaches it as `[[note#Path C:\|shown]]`, as in Obsidian. The backslash
escapes the bar there, so a heading `Path C:` matches first, and Norn tries
`Path C:\` when the note has no such heading. Outside a table,
`[[note#Path C:\\|shown]]` names `Path C:\` and not `Path C:`. In a table write the
backslash once, because Obsidian ends the cell at a doubled one and shows no link.
`get` and `edit` need the heading's own backslash, as in `note#Path C:\`.

Norn does not try the backslash for a chain of headings, such as
`[[note#Top#Path C:\|shown]]`, or for an anchor that opens with heading markers.
Outside a table, double the backslash in those. A repair writes `\\|` only over a
plain bar. It skips a link with an escaped bar as `link_not_rewritable`, because
that link can stand in a table.

```sh
norn --vault notes validate --kind link/missing-anchor --summary
norn --vault notes find --has-finding link/missing-block
```

If you filtered these links in norn 0.48, use the kind in place of the code or
reason:

| norn 0.48 | Now |
|---|---|
| `--code link-anchor-missing`, `--reason anchor-missing` | `--kind link/missing-heading` |
| `--code link-block-missing`, `--reason block-ref-missing` | `--kind link/missing-block` |

Norn 0.48 also filed a Markdown link's missing block, such as `[text](note.md#^id)`,
under `link-anchor-missing`. It is now `link/missing-block`, so use
`--kind link/missing-anchor` to keep everything that filter found. Norn 0.48
answered `--reason block-missing` with no findings, since that is not a reason it
reports.

### Check the type of the note a field links to

A schema rule can say which `type` a note must have when a frontmatter field
links to it:

```yaml
version: 1
rules:
  task:
    match: { frontmatter: { type: task } }
    target_type: { project: project, parent: [phase, initiative] }
```

`target_type` maps a field to one type name or a list of them. Here a task's
`project` must link to a note whose `type` is `project`, and each link in
`parent` to a phase or an initiative. The names are compared with the note's
`type` exactly, case included. The schema is refused when a list or a name is
empty, when a name is not a single value, when it declares the field as a type
that holds no link, or when rules that always apply together leave a field no
type in common.

Three things are checked apart. Declaring a field `type: link` says its value is
a link. Link findings such as `link/broken` say whether that link reaches one
note. `target_type` says what `type` that note may have, and applies to every
wikilink in the field, whether or not the schema declares the field. That
includes links inside a map or a nested list, which norn 0.48 did not check.

Each link that reaches a note of another type, or of none, files
`field/wrong-target-type` on the note holding the link. It is a warning unless
the rule sets a `severity`. When several rules constrain one field, the note's
type must be in all their lists, and the one finding cites every rule. In JSON,
`target` is the field, `value` is the type found, or null where the note has
none, `head` names the note, and `target_type` holds the link as written and
the types allowed.

```sh
norn --vault notes validate --kind field/wrong-target-type --format json
norn --vault notes find --has-finding field/wrong-target-type
```

A link that is broken, ambiguous or names a file that is not a note is not
checked for a type. Neither is a link to a note whose frontmatter cannot be
read, or a link from or to a note [exempt from
validation](#exempt-templates-from-validation). A link that names a heading its
note lacks can have both findings. The finding stays current when only the
linked note changes.

This check never refuses a write, and `repair` lists its findings as skipped,
because no fix can tell which note you meant. Run `norn vault reload` after
editing the schema.

In norn 0.48 this was `field_references`, whose findings had the code
`frontmatter-reference-type`:

| norn 0.48 | Now |
|---|---|
| `field_references: { project: { target_type: project } }` | `target_type: { project: project }` |
| `--code frontmatter-reference-type` | `--kind field/wrong-target-type` |

## Preview and approve changes

`new`, `set`, `edit`, `move`, `delete`, `rewrite-wikilink`, `repair`, `apply`,
`init` and `vault migrate` preview without writing under `--dry-run` and apply directly
under `--yes`. Choose at most one. Otherwise, when stdin and stderr are
terminals, the CLI previews on stderr and asks whether to apply that exact
plan. Enter declines with exit 5. Redirecting stdout or choosing JSON keeps
this behavior. In CI, with `--no-input`, or without both terminals, the
default is a preview.
A successful preview exits 0. A plan with nothing left to change needs no
confirmation.

Document changes accept repeated `--condition` options, each a JSON author
condition. `--force` allows and reports new schema violations. It
grants no approval and leaves all other checks in place. For `apply`, these
settings come from the plan. The host supplies the conditions for `repair`
and `vault migrate`. Neither command accepts `--force` or `--condition`.

### Read what the audit history holds of a change

Norn saves each change in the vault's [audit history](audit.md) before it
writes a file, and the outcome after. The answer names the record:

```text
Applied to notes.

  ~ changed  projects/plan.md
Audit record e006c7628f9ec7f8dd3699dbb8dc1656
```

In JSON the record is `report.record`, or `error.record` for a change that was
refused, interrupted or failed. It is absent from a preview, and from a request
that was refused before it had a complete plan. When the history could not take
the outcome, `record.unsaved` gives the `cause`:

- With `record.id`, the record stands without its outcome. An applied change
  was made all the same. Norn saves the outcome before the vault's next write.
- Without `record.id`, the history holds nothing of the request. This happens
  only when nothing was written.

With `host/apply-outcome-unknown`, the record named may not have its outcome
yet. To see what came of it, read it with [`norn audit --record`](#read-one-record).

The record names the command you ran, also when you approve its change at the
prompt. A plan you saved and send with `norn apply`, or over MCP with `apply`,
is recorded as `apply`.

**A change that cannot be saved first is not made.** The command stops with
`host/audit-unavailable`, and no file has changed. `--force` does not bypass it.
Previews, reads and other vaults go on working. `detail.cause` in the JSON error
says why, and the message gives the remedy:

| `cause` | Class | Exit | What to do |
|---|---|---|---|
| `busy` | `unavailable` | 24 | Let whatever holds the history finish. A recovery of it can be what holds it. |
| `no_space` | `operator` | 25 | Free space on the disk that holds Norn's data directory. |
| `not_permitted` | `operator` | 25 | Give the history's directory, and the `audit` directory that holds it, mode 0700, and the history's files mode 0600. |
| `io` | `operator` | 25 | Correct the cause the message names. |
| `damaged` | `operator` | 25 | [Recover the history](#recover-an-audit-history) from a backup, or start a new one. |
| `lost` | `operator` | 25 | Mount the data directory's volume if it is not mounted. Otherwise treat it as `damaged`. |
| `newer_format` | `operator` | 25 | Use the Norn build that wrote the history. |

After one of the first four, repeat the command once the cause is gone. The
others stay until the history is [recovered](#recover-an-audit-history) or the
right build runs. Do not delete any of the history's files. `norn vault status
--vault NAME` and `norn doctor` show that a vault's writes are refused, with the
cause the host last met, what a look at the history's files finds now, and the
remedy.

### Numbers in JSON field values

For `new`, `set`, `--condition` and `apply`, a JSON number without a fraction
or exponent must be between `-9223372036854775808` and `9223372036854775807`
inclusive. This applies inside lists and maps and to both authored and
resolved plans, and to plans written in YAML. Bare `-0` means integer zero. A
fraction or exponent makes a finite floating-point value, so `-0.0` stays a
float and `1e0` writes `1.0`.

Earlier versions read bare `-0` as the float `-0.0` and could round an
oversized integer to a float. Norn now refuses oversized integers before
previewing or writing. To preserve every digit of an
identifier, send a string, for example `--set-json 'id="18446744073709551617"'`
or `--set id=18446744073709551617`.

### Depth of field values

A frontmatter value sent with `new`, `set`, `--condition` or `apply` can nest
at most 50 lists and maps. `[[1]]` nests two. The limit applies to plans in
JSON and YAML, and to resolved plans. Norn refuses a deeper value before
previewing or writing.

## Create documents

Give `new` a vault-relative path and the full document text. The host fills
required defaults and refuses to overwrite an existing file. Omit the path
to use a creation rule with `--as`, or omit both to capture in the inbox.
These forms depend on the vault schema and take text as an optional body.
[Creation templates](templates.md) describes the tokens and filters that
creation rules, the inbox and schema rules use.

```sh
norn --vault notes new projects/plan.md --content '# Plan' --dry-run
norn --vault notes new --as task --var project=docs --set status=draft
printf '%s\n' 'Call Sam' | norn --vault notes new --stdin
```

For rule and inbox fields, repeat `--set FIELD=TEXT` or
`--set-json FIELD=JSON` in field order. Use one spelling per invocation.
For a mix of types, use `--set-json` throughout, for example
`--set-json 'code="001"' --set-json done=false`. Each field and each rule
variable can appear once.

For both `new` and `edit`, `--content` takes literal text, even a single
`-`. Only `--stdin` reads piped UTF-8. Attach an option-like value with
`=` and put option-like paths after `--`, as in
`norn --vault notes new --content=-draft -- -note.md`.

## Change frontmatter

`set` takes one vault-relative document path or a set of filters. The host
expands filters when it plans the change. A filter that finds no documents
leaves the operation unresolved and the host refuses the plan.

```sh
norn --vault notes set projects/plan.md --set status=done --dry-run
norn --vault notes set --where 'status=[draft,review]' --set-json checked=true
norn -C ~/notes set projects/plan.md --push 'tags="work"' --yes
```

`--set FIELD=TEXT` preserves literal text such as `001`. Use
`--set-json FIELD=JSON` to write a typed value. `--push FIELD=JSON` appends one
list element, `--pop FIELD=JSON` removes all equal elements and `--remove FIELD`
deletes a field. Use one kind of change per field. Repeating the same
option preserves order. For example, two `--push` options append values in
the order given. To combine different operations on one field, put them
in an authored plan and use `norn apply`.

Setting a list over a list writes only the items that differ. The items that
stand still keep their quoting, and every comment stays where it is. A comment
on a line of its own belongs to the item below it, or to the item above when it
is indented past that item's `-`. If a comment cannot stay with its item, for
example because the new list leaves that item out or moves it, the host refuses
the change and writes nothing. Edit the comment first, or name the item with
`--pop`, which removes a block list's item together with the comment on its
line. A list with no comments is rewritten whole, with only the quoting it needs,
when its items cannot be edited one by one or the edit would pass the size limit
of the frontmatter.

A plan can also rename a field. The operation
`{"kind":"rename_frontmatter","fields":{"path":"a.md","field":"old","to":"new"}}`
changes the name and leaves the value, its comments and its place as they are.
It is refused where the note already has the new field.

## Edit text

`--replace OLD` requires exactly one occurrence. `--replace-body` keeps the
frontmatter. To edit a section, give its heading to `--replace-section`,
`--append-to-section`, `--insert-before-heading` or `--insert-after-heading`.
Body and section edits use the document's line endings. `--delete-section`
removes the heading and section and takes no content.

```sh
norn --vault notes edit projects/plan.md --replace draft --content final
norn --vault notes edit projects/plan.md --append-to-section Notes --stdin < update.txt
norn --vault notes edit projects/plan.md \
  --edit '{"edit":"str_replace","old_str":"Next","new_str":"Done"}' \
  --edit '{"edit":"append_to_section","heading":"Done","content":"Published\n"}'
```

Choose one edit option. To compose several, repeat `--edit` with one native
JSON edit per occurrence, as in the last example. The host applies each
edit to the previous result and refuses ambiguous or missing matches.

## Move, delete and retarget links

```sh
norn --vault notes move projects/plan.md archive/summary.md --dry-run
norn --vault notes move drafts archive/drafts --dry-run
norn --vault notes delete obsolete.md --rewrite-to projects/current --dry-run
norn --vault notes rewrite-wikilink 'Old name' 'New name' --dry-run
```

`move` takes two document paths or two folder paths. A folder move takes
the documents beneath it. The preview lists other files left behind, link
rewrites and warnings. `delete` refuses a document with backlinks unless
you redirect them with `--rewrite-to TARGET` or explicitly leave them as
written with `--allow-broken-links`.

Moves and redirecting deletes update both Markdown links and wikilinks.
`rewrite-wikilink OLD NEW` changes only wikilinks, including those in
frontmatter. A missing OLD selects broken wikilinks to that path. Give
whole document targets without anchors. The destination must resolve to
one document. Each rewritten link keeps its own anchor, title and embed marker.
In a table, the backslash in `[[old\|Old plan]]` stays too, so the row keeps its
cells.

Check link warnings alongside the file results, including after `--yes`.
For example, if `[[old]]` appears in both the body and a YAML flow list
such as `refs: ["[[old]]"]`, the body can change while the list stays
intact. Norn reports `changed` for the file and `skipped_unplaced` for
the link it could not edit. A file where every rewrite was skipped can
show `unchanged` with a warning.

JSON and JSON Lines put warnings in `report.forecast.links` for previews
and `report.links` for successful writes. Each warning identifies the
holder, syntax and address and gives one reason for that group. Repeated
links can share a warning. Also check for links left broken, made
ambiguous or retargeted, including in files the plan did not write.

## Repair findings

`repair` plans one batch of fixes. Narrow the selection with the same
explicit document filters, `--kind`, `--field`, `--target`, `--severity` and
`--rule` as `validate`. The host refuses an unsupported selection before planning
any changes. `--severity warning` plans fixes for warnings alone, though a fix can
also settle an error on the same note. It chooses findings, while `--threshold`
chooses how sure a fix must be. A repair of `--kind link/missing-anchor` covers
missing headings and missing blocks. Only a missing heading has a suggested fix.

A [family](#select-a-whole-family-of-findings) such as `--kind 'link/*'` repairs
every kind in it, at the same threshold and with the same skips as naming each
one. A family includes kinds added in later versions, so after an upgrade the
same command can start fixing more. This matters most for an automated repair,
which applies without a preview. To pin what it may fix, repeat `--kind` with
exact names:

```sh
norn --vault notes repair --kind link/broken --kind link/missing-heading --dry-run
```

```sh
norn --vault notes repair --rule tasks --threshold declared --limit 20 --dry-run
norn --vault notes repair --kind link/broken --threshold suggested --dry-run
```

To fix one thing at a time, select the
[field or the link](#select-findings-about-one-field-or-link) it is about. Where
notes lack both `owner` and `status`, this fills in `owner` and leaves `status`
reported:

```sh
norn --vault notes repair --field owner --dry-run
norn --vault notes repair --target 'old plan' --dry-run
```

Only the selected findings are planned. Their fixes can still reach further, and
the report says so:

- A fix for a broken link changes every link to that address in the note,
  whatever heading each one names. When `--target 'old plan#Goals'` also changes
  a plain `[[old plan]]`, the fix carries a note with the number of other links.
  A fix for a missing heading changes only the links that name that heading. Where
  one of them reaches a heading through its `\|`, the fix is skipped.
- A field fix that would make another field required is skipped, and the skipped
  finding names that field.

A misplaced note moves where its rule's
[`route`](templates.md#route-misplaced-notes) sends it, which can use the note's
own fields. A note skipped as `route_field_unusable` stays where it is. Its
record names the field, and says whether to correct it or to run the repair again.

The default threshold, `derived`, includes fixes declared in the schema
and fixes with a unique answer. Use `declared` for schema fixes alone.
Review guesses carefully before approving a batch with `suggested`.
The report explains skipped fixes and lists any schema advisories separately.
An advisory never changes a file.

Each skipped finding is a record of its note, its kind, the field, link or tag it
is about and the reason it was skipped:

```text
Skipped findings:
path    notes/b.md
kind    document/undeclared-tag
tag     draft
reason  no_declared_fix

path    notes/b.md
kind    link/broken
link    gone
reason  no_declared_fix

path    tasks/a.md
kind    field/required-missing
field   owner
reason  no_declared_fix

path    tasks/a.md
kind    field/wrong-target-type
field   project
link    people
reason  no_declared_fix
value   "person"

4 records
```

A fix changes only the list item or field name it is about. The comments and the
other items' quoting stay as written, except that a list with no comments is
rewritten whole when its items cannot be edited one by one or the edit would pass
the size limit of the frontmatter. A fix to a list item, a value's shape or a
field name that would lose a comment is skipped as `judge_would_refuse` with a
note that says so, and the rest of the note is still repaired. So is a fix to a
field whose value would nest [deeper than a plan can
hold](#depth-of-field-values). A removal the
schema declares deletes the field together with its comments and is not skipped.

Anything else that explains the skip, such as the value found, the answers that
tied or the fix a lower threshold would make, follows in its record. A finding
about the whole document names no field, link or tag.

To see one of these findings again, copy its field to `--field` or its link to
`--target`, unless the link [holds `[[`, `]]` or
`](`](#select-findings-about-one-field-or-link):

```sh
norn --vault notes validate --field owner
norn --vault notes validate --target gone
```

In JSON, each entry of `report.plan.provenance.skipped` holds `finding`, `reason`,
`path` and `kind`, with `field`, `link` and `tag` where they apply. JSON has the exact
text to copy, because `records` escapes control characters. The path is where the
note stood when the plan was made, even if the same plan moves it. For
`directory/unreadable`, it is the folder.

`--limit` counts findings. A batch includes every selected finding in its
last document, even if that exceeds the limit. Repeat the selection with
`--cursor` and the value from `report.plan.provenance.cursor` to continue
after that document. Approving the preview applies only the plan shown.

## Migrate control files

`norn --vault notes vault migrate --dry-run` checks the registered schema
and vault configuration. Missing files stay absent. Both formats are
current in this build, so an attached vault with readable, current files
answers `already_current` without a prompt.

When a migration is available, confirmation applies the exact preview.
A changed registration, different rewrite or changed target set stops
the migration with `vault/approval-refused` and exit 22. Nothing is written. Run
the command again to preview the current migration. `norn init` confirms its
starter in the same way. The host reloads the vault after a successful write. If
activation fails, the report keeps both the applied change and
`reload_refused`. The exit code reflects the refusal. Check the files and
use `norn --vault notes vault reload` to activate them.

## Apply a saved plan

Save the `report.plan` object from a JSON preview intact, preserving map
order and number types. Keep plan files private as they can include document
content. Apply a saved plan with the norn version that made it or a newer one. An
older version refuses a plan with a key or an operation it does not know. A newer
version can refuse a plan too, when the vault holds links it reads differently,
such as `[[note\|text]]`, or when the plan holds a value that nests [deeper than
50 lists and maps](#depth-of-field-values), which older versions allowed. Nothing
is written. Run the preview again, with a shallower value where the plan nests
too deep.
`apply` accepts one native plan from a file or piped stdin. With `-C DIR`,
relative plan paths start at `DIR`. The plan names its vault even when the file
lives elsewhere. An optional `--vault` must match.

```sh
norn apply plan.json --dry-run
norn apply - --dry-run < plan.json
norn apply plan.json --yes
norn apply operations.yaml --dry-run
norn apply - --input-format yaml --dry-run < operations.yaml
```

### Write operations in JSON or YAML

A file ending in `.yaml` or `.yml` is read as YAML. Every other file is read
as JSON, and so is piped input. `--input-format json` or `--input-format yaml`
overrides both.

```yaml
plan: operations
vault: {by: name, name: notes}
operations:
  # Comments are allowed.
  - kind: create_document
    fields:
      path: projects/handoff.md
      content: |
        # Handoff

        Call Sam about [[projects/plan]].
```

Both formats take the same operations. In YAML, `yes`, `on` and dates are
text, while an empty value is `null`. Quote a number that must stay text.
`|` keeps the line breaks inside the text and one at the end. `|+` keeps them
all.

A file that already holds a JSON operations plan is read as JSON, even when
its name ends in `.yaml`. Any other YAML input is refused before its values
are read if it holds one of these:

- An anchor (`&name`), an alias (`*name`) or any tag (`!name`, `!!name` or
  `!<uri>`), standard tags included. Write the value out, and quote text that
  starts with `&`, `*` or `!`.
- A raw U+0085, U+2028 or U+2029 character, even in a comment. YAML can read
  each as a line break. Remove it, or write it as `\u0085`, `\u2028` or
  `\u2029` inside double quotes.

Norn also refuses a `<<` key, a key that is not text or is written twice,
`.nan`, `.inf` and a second document. Nothing is written when an input is
refused.

A resolved plan is read from JSON only, and one written as YAML is refused.
Apply the original JSON preview.

Plans written for Norn 0.48.3 are not read. Write them again as operations.
Norn 0.48.3 also read a file with an uppercase ending, such as `.YAML`. Norn now
matches the lowercase endings only, so rename the file or pass
`--input-format yaml`.

If a check fails, the host publishes nothing. A fresh plan in a refusal
needs separate review. Exit 6 means publication was interrupted after some
changes landed. Inspect `error.detail.landed` and `error.detail.cause`, then
save `error.detail.plan` to preview what remains. Exit 7 means the write
outcome is unknown. When the command submitted a resolved plan, the JSON and
JSON Lines error carries that exact plan at `error.detail.plan`, so a pipeline
keeps a copy: extract it, run `norn apply plan.json --dry-run`, then
`norn apply plan.json --yes` once the affected files are inspected. The CLI
never resubmits the plan itself. When the command submitted raw operations, the
CLI adds nothing: a local failure has no `detail`, and a host refusal keeps the
host's own `detail`, which for `host/apply-outcome-unknown` holds the plan the
host resolved. Repeating the original operations requests a new
change. Even a resolved plan can reapply a change someone has since undone.
For a migration, a previewed plan sits at `report.plan` inside the
`migrated` result. If you recover control files with `apply`, run
`vault reload` separately to activate them.

When a rewrite already landed, Norn may no longer have the original text
needed to verify why a link stayed as written. A retry names those files
in `incomplete_link_holders` beside `links` in the preview or applied report.
Review their original preview if available. Norn still reports any warnings
it can verify.

## Check the installation

`norn doctor` reports on this machine's installation and the
registry's health as the running host sees it. The installation half checks
that the config directory and the token file are present, whether the private
host log of an auto-launched host could be opened, and that a verified host
answers at the endpoint. The registry report counts vaults in each
state, lists vaults needing attention, such as one whose audit history refuses
its writes, and shows each vault's search engine
health. It also flags problems such as a missing root or two names sharing
one root.

```sh
norn doctor
norn doctor --format json
```

Each vault needing attention is one line: the vault, what happened in the
host's own words, and the next step, such as running `norn init --vault NAME`
for a vault with no schema. A command a next step names carries the
`--config` and `--port` the command was run with, so it reaches the same
host. For a control file that failed to load, the next step is to fix the
file and then either run `norn vault reload --vault NAME`, if the vault is
serving, or any command that reads the vault, if its first attach failed and
a reload would be refused. `norn vault status --vault NAME` explains the same
conditions in its state, control files, last reload and warning lines, and
names only the step that applies to where the vault stands. A settings file
that does not parse leaves the endpoint unresolved, and the `endpoint` line shows
the parser's message on its own lines, each under the first.

The host log check names the log's path and is `usable`, `not_created_yet`
(no state directory or log yet, as on a first run, and no fault) or
`unusable` with the reason, such as a state directory open to the group or
world, or one a launch could not create a file in. A launch that cannot open its log warns on a successful command; after
a failed machine command stderr stays the one failure line, so run `norn doctor`
to see an unusable log.

A config directory or token file whose mode reaches beyond its owner is refused
and never repaired, by a command and by `doctor`. The message adds the fix:
`chmod 700` for the directory or `chmod 600` for the file, with the path
quoted for a shell. A path that a terminal would rewrite, such as one holding
a control character, gets the instruction to restrict it to its owner and no
command.

Without `--recover-audit`, `doctor` never starts a host, changes nothing and
takes no `--vault`. With no
host running, it still reports the installation, says why the registry report
is unavailable and exits 24. A lost connection after verification keeps the
installation results and reports why the registry check failed. A reported
registry exits 0 even when it names problems.

## Check compatibility before a version change

`norn serve --check` asks this `norn` binary whether it can take over the
installation it would inherit. Run the binary you are about to install, not
the one already installed: the check uses the invoked binary's own readers and
never asks a running host, so a host already serving keeps serving untouched.

```sh
norn serve --check
norn serve --check --format json
```

The check reads the settings file, the config directory, the token file's
format (never a token), the registry, the transition ledger and the
installer's receipts (`installations.toml`). A ledger or receipts file this
build refuses (a later format version, bytes that do not parse, and for the
ledger a mode open to others or a key it does not read) blocks, and the
finding names its path. Each registration names the build the ledger records
as the last to open it, as `activated` in the JSON report. For every registration it reads the
root, the schema source, including an external one, the vault's
`.norn/config.toml` and the engine settings, and it judges the derived store
and semantic sidecar by their metadata. It judges every
[audit history](audit.md) the same way, live and archived, but none whose
[purge](#purge-an-archive) has begun. It reads no notes, computes no
embeddings, starts no host, binds no port, writes no token and changes no
file or database.

Each registration gets one class:

- `compatible`: the vault opens as it stands.
- `lossless_work`: the index is built or rebuilt from the vault. Embeddings
  are kept.
- `embeddings_discarded`: the semantic index was written for another model or
  format and is computed again, so semantic search coverage is lost until then.
- `offline`: nothing stands at the root's path.
- `blocked`: a control file or schema cannot be read or parsed, the schema
  states a version this build cannot read, the root is not a readable
  directory, derived state cannot be read, or this build cannot use the vault's
  audit history. Each finding names the path and the remedy.

An audit history that is newer than this build, damaged, lost or open to other
users blocks, because this build would refuse every write to the vault. One the
check cannot read blocks too, because the check cannot judge it, though it may
still open. For example, the check cannot read a vault's history whose filled
`-wal` file has lost its `-shm` file, but the next change, query, export or
[recovery](#recover-an-audit-history) can. Delete none of the history's files.
An older one is a `warning` finding and leaves the class as it is. The first use
of it by the new build migrates it without loss, and the build you are replacing
could then no longer write to the vault. Every use counts, a read of its records
included. Only this check, the vault's status and
`norn doctor` without a recovery leave it as it is. An archived
history, which no registration names, blocks nothing. One this build cannot read
is a `warning` finding beside the machine files. So is an older one: the first
query or export of it, or the deletion of its old records, migrates it without
loss, and the build you are replacing could then no longer read it. The check reads what an open reads, so damage deeper in a history is
found only when Norn uses it or by a recovery. When the registry is refused, no
history is judged, since nothing says which are live.

A host can stop while the check runs. The check then judges the closed
databases. If the host closes a database while the check is reading it, SQLite
leaves that database's `-wal` and `-shm` files in place, as it does beside any
reader. No data is lost, and the next host to open the database clears them
when it stops.

A missing `.norn/schema.yaml` or `.norn/config.toml` is the empty default and
no finding. A refused `[engine.semantic]` section is a warning, because the
vault still serves with the engine off. Keys this build does not read in the
vault config or in the vault's registry entry are reported as `ignored`
findings, since a newer build may use them. Unknown keys in the machine settings
are `warning` findings. A [user service](#run-the-host-as-a-user-service)
definition written by a newer build is a `warning` finding: the service still
runs, and this binary's service commands leave the definition as it stands.

The exit status is the verdict: 0 when every registration is `compatible` or
needs only `lossless_work`, 8 when nothing blocks but a decision is needed
(embeddings to discard or an offline root), and 9 when anything blocks. The
report also names the binary's build identity and how many files and
databases the check read.

## Prepare a version change

After reviewing the check's report, run the binary you are about to install
once more with `--prepare`, before you replace the installed one. It records
the change in the transition ledger, so the new build's first use of each
vault finds the approvals you gave:

```sh
norn serve --check --format json > report.json
norn serve --prepare --report report.json
norn serve --prepare --report report.json --approve-regeneration notes
```

`--report -` reads the report from stdin. `--approve-regeneration NAME`
approves, for that vault only, the embeddings discard the report names; give
it once per vault. `--allow-offline` approves marking unavailable roots on a
downgrade or on a change from an unknown build; an upgrade marks them without
it. No other flag approves a discard.

The step first runs this binary's check again. It refuses with
`serve/report-stale` (exit 22) when another build made the report, or when
any vault's registration, class, planned work or last-opening build has
changed since: check again and review the new report. A blocked report
refuses before anything is written, in the blocking finding's own code, and
so does a discard left unapproved, with `host/transition-unapproved` (exit
22) naming each vault.

Then the step writes the records through whichever host serves the channel.
With none running, it takes the channel lock and writes them itself, binding
no port and starting nothing; a host started meanwhile waits for it. With a
host running, it asks that host. A host of a build that cannot prepare is
refused with `serve/host-unprepared` (exit 25), naming its build: stop that
host and run the step again. Nothing is written in either refusal.

It prints a receipt naming each vault, the build the change leaves and the
direction of the change, and exits 0. The build the change leaves is the
running host's, since that is the build installed; with no host running, it
is the build that last opened the vault, or unknown where none has. An
answer lost after the request was sent exits 7: check `norn vault status
--vault NAME` before running the step again, which writes the same records. When it can neither take the channel
lock nor reach a verified host it exits 1. `--format` applies with `--check`
or `--prepare`, and the preparation flags only with `--prepare`.

## Install a release

The one-time installer, `scripts/release/install.sh`, downloads and verifies a
release, then runs the release's own executable as `norn install`. That
command authenticates the release again. Then the release's executable,
staged beside the destination, runs this check and the preparation above,
whichever `norn` started the command. Then `norn install` replaces `norn` in
its directory in one rename, with a receipt. It
refuses an older release than the installed copy or the build that last
opened a vault, except a confirmed return to the latest stable release. See
[installing Norn](install.md) for every option, exit and recovery step.

```sh
norn install --manifest norn-release-manifest --signature norn-release-manifest.sig --archive norn-x86_64-unknown-linux-musl.tar.xz --release 0.51.0
```

`--latest` says the release is the origin's latest stable release. Before it
lets a downgrade through, `norn install` verifies that claim at the origin.

## Update a managed copy

`norn self-update` replaces the copy it runs from with the newest verified
release its update preference takes. Stable is the default. `--channel
nightly` records the nightly preference for this copy, and `--channel
stable` records stable again. `--check` reports what an update would do and
changes nothing.

```sh
norn self-update --check
norn self-update --channel nightly
```

Only a copy whose receipt names its exact path, digest, target and build
replaces itself, through the same check, preparation and replacement as
`norn install`. An older release is never taken, except the return from a
nightly to the latest stable release once the preference is stable. That
return needs `--confirm-downgrade VERSION`, and the refusal without it
prints the command. A host started on demand is replaced by the new build,
unless the update runs with `--port` or `--config`, which only connect: then
the next command run without them replaces it. An explicitly started host
keeps serving until you restart it. The command
is local and is not an MCP tool. See
[updating a managed copy](install.md#update-a-managed-copy) for every option,
selection rule and exit.

## The first use after a version change

The host records which build last opened each vault safely, in
`transitions.toml` beside the registry. When a different build first opens a
vault, or a build opens a vault whose index an earlier build wrote, the host
runs the check's own judgment over that vault before it opens anything. The
audit history is left out: a vault opens and answers reads whatever its history
holds.

- A `compatible` or `lossless_work` vault opens. `norn vault status --vault
  NAME` shows a `version_transition` warning naming both builds and the work,
  and each answer read before the vault first stands ready carries the same
  warning on stderr.
- An `embeddings_discarded` vault is refused with `vault/transition-withheld`
  (`regeneration_unapproved`, exit 22) unless consent for that discard was
  prepared for this build. The remedies are an agent-assisted migration, or
  approving the regeneration with `norn vault rebuild --vault NAME`, as
  [Rebuild a vault](#rebuild-a-vault) describes. The rebuild needs no
  restart, and the vault serves once it finishes.
- A `blocked` vault is refused with `vault/transition-withheld` (`blocked`,
  exit 25), naming the file and the remedy. After repairing it, restart the
  host, or run `norn init --vault NAME`, which asks the host to open the vault
  again (a vault whose schema stands is reported as already set up, and
  nothing is written). A read alone does not open it again.
- An `offline` root fails as an unavailable root always does, and the vault is
  judged again when the root returns.

A transition ledger this build refuses (a mode open to others, a later format
version, a key it does not read, bytes that do not parse) refuses every vault
with `host/transition-ledger-refused` (exit 25), naming the file and the
remedy. The host still starts and answers `vault status`, `doctor` and the
token commands, and `doctor` names the ledger as a machine finding.

`vault status` shows each vault's transition record: the build that last
opened it, and a prepared transition's builds, direction, offline marker and
whether its consent stands. `doctor` lists a vault with a prepared transition,
an offline marker or a withheld transition as needing attention. `vault set`
and `vault unregister` are accepted over a withheld vault, except in the moment
the job that withheld it is still ending. The command then stops with
`host/entry-held` (exit 24), and the same command succeeds when sent again
once that job has ended.

## Rebuild a vault

`norn vault rebuild` discards a vault's index and builds it again from its
documents, even when the vault is healthy. It is also the recovery for a
vault that the first use after a version change withheld. It never writes a
note or a control file, and it keeps the vault's embeddings: those of
unchanged documents are reused.

```sh
norn vault rebuild --vault notes --dry-run
norn vault rebuild --vault notes
```

`--dry-run` reports the work, what happens to the embeddings and why the
rebuild runs, and changes nothing. A rebuild that starts says so and exits
0 while the host builds the index; follow it with `norn vault status --vault
NAME`. It works on a vault no read has attached, and on one a version change
withheld, whose park it withdraws. While a request or a job holds the vault
it stops with `host/entry-held` (exit 24), as `vault set` does. That includes
the moment the job that withheld the vault is still ending: a rebuild that
would otherwise run, with the approval it needs, stops there and succeeds when
sent again once that job has ended. A `--dry-run` is answered in that moment,
and a rebuild refused for a reason of its own is refused for that reason.

Where this build would discard the embeddings, because another build or
model wrote them, the rebuild runs only with the approval the dry run
prints:

```sh
norn vault rebuild --vault notes --dry-run
norn vault rebuild --vault notes --approve-regeneration regenerate-0123456789abcdef
```

Semantic search over the vault covers nothing until the regeneration
finishes. The approval binds the vault, its root, the build that answers and
the discard. Without it the rebuild is refused with `vault/rebuild-refused`
(`regeneration_unapproved`, exit 22), naming the approval; with one that no
longer matches, because the root, the build or the discard changed since
the dry run, it is refused as `approval_stale` (exit 22): run the dry run
again and review it. `--yes` and `--force` never approve a regeneration.

A rebuild cannot repair what this build cannot read. Authored config or a
schema it cannot read is refused as `blocked` (exit 25), naming the file and
the remedy; nothing is discarded, and a vault that was serving goes on
serving. An embedding model that is not installed is refused as
`regeneration_unavailable` (exit 25); Norn never downloads one. An
unavailable root is `vault/root-unavailable`. A regeneration that fails
after the rebuild started leaves the old embeddings in place and the vault
serving its index; `vault status` shows the engine's failure, and the same
approved rebuild runs it again.

## Recover an audit history

When a vault's [audit history](audit.md) cannot take a record, Norn refuses the
vault's writes with `host/audit-unavailable`. Reading goes on. To accept writes
again, correct the cause, and then recover the history:

```sh
norn doctor --recover-audit --vault notes
```

The recovery goes through the host. It works whether or not the vault is
attached, and it keeps the vault's reads available. In this order, it:

1. Reads the whole history and checks it, without changing a file.
2. Saves each outcome the host still knows, and settles each record that a
   stopped host left as `unknown`.
3. Saves a recovery mark in the history, which shows that a record can be saved.
4. Accepts writes again.

If a step fails, writes stay refused and the answer gives the cause. Run the
recovery again once that is corrected. You can also recover a history that has
nothing wrong with it.

First find the cause with `norn doctor`. Then:

| Cause | Before you recover |
|---|---|
| `busy` | Close whatever holds the history's database, such as a database browser or a backup tool. |
| `no_space` | Free space on the disk that holds Norn's data directory. |
| `not_permitted` | Give the history's directory, and the `audit` directory that holds it, mode 0700, and each file in the history's directory mode 0600. The user Norn runs as must own them all. |
| `io` | Correct what the message names. Delete none of the history's files. |
| `damaged` | [Put a backup back](#put-a-backup-of-a-history-back). Without a backup, [start a new history](#start-a-new-audit-history). |
| `lost` | If Norn's data directory is on a volume that is not mounted, mount it. Otherwise treat it as `damaged`. |
| `newer_format` | Use the Norn build that wrote the history. A recovery by this build cannot help, and a new history is not offered. |

A recovery that is refused as `damaged` or `lost` takes the place of the cause
found before it. `norn doctor` and every later refusal then tell what that
recovery found, so go by the newest cause.

For the first four, a write tries again by itself, so repeating the command is
enough. A recovery shows that it works before you change a note.

The recovery reports two signs that entries are missing, and keeps both in its
mark:

- `log_missing`: the history's `-wal` file was gone, cut short or damaged.
  Entries saved last may be missing. Norn learns of a missing or shortened file
  from the `-shm` file beside it. A copy that left out both leaves no sign.
- `missing_records`: changes the host made whose records this history does not
  hold, as after an older backup is put back.

A recovery waits up to five seconds for a change that is being written, and then
stops with `host/entry-held` (exit 24). Changes, previews and other recoveries of
the same vault that arrive meanwhile wait until the recovery ends. Reading a
history of a million records takes several seconds. Other vaults do not wait for
that.

### Put a backup of a history back

A history is the whole directory `audit/<history ID>/` in Norn's data directory.
`norn vault status --vault NAME` shows the ID, and the refused recovery names the
directory.

1. Stop the host, so nothing holds the files.
2. Move the damaged directory aside. Keep it: it is the only copy of what was
   saved after the backup.
3. Copy the whole directory back from one backup, with every file that is in it.
   A `-wal` file holds saved entries. Never combine files of two backups.
   Norn refuses the files of two histories put together as `damaged`, and names
   the one that belongs to another history where it can. It cannot tell every such
   mistake, nor always a `-wal` file that the copy cut short: see
   [the limits](audit.md#files-of-two-histories).
4. Give the directory mode 0700 and each file in it mode 0600.
5. Recover the history.

Leave the files beside the directory, whose names start with the same ID, as
they are. `.anchor` says that a history was put there, and always stays.
`.damaged` and `.lost` keep writes refused, and `.log-missing` keeps the sign
that entries may be missing. Only a recovery clears those three. A Norn that was
stopped at the wrong moment can also leave `.new-reason`. It says nothing yet, and
a later recovery clears it. Norn cannot tell how old a backup is, so changes
recorded after it are missing from the history without a further sign than the mark.

### Start a new audit history

Do this only when a `damaged` or `lost` history has no backup. The vault's
records then start over in a new history. First see what that would mean:

```sh
norn doctor --recover-audit --vault notes --start-new
```

This changes none of the history's files, starts nothing and exits 22. If it
finds damage or a loss, writes stay refused from then on. The message names the
vault, the cause, the history that would stop, the directory its files stay in,
and a token. To approve exactly that, give the token back:

```sh
norn doctor --recover-audit --vault notes --start-new --approve new-history-0123456789abcdef
```

The token covers the vault and every field of its registration, the history, the
cause, and the name, size and content of each file in the history's directory. If
any of them changes, the token no longer matches. The command then exits 22,
changes nothing and gives the token for what stands. `--force` and `--yes` are
no options of this command, and it never prompts.

The new history begins with a gap mark: the earlier history's ID, the cause and
its directory. The gap mark also names each change whose outcome the host still
knew and could not save. The vault keeps its detail level and age limit. The
earlier history's files stay as they are, and no note changes.

If the new history cannot be made, for example because the disk is full, the
answer gives that cause. Correct it and repeat the command. The same token works
while nothing it covers has changed.

If Norn stops before the new history is in use, the vault still has its earlier
one and still refuses writes. Run the command again without `--approve` to see
the token. Each attempt that stops part-way can leave one unused directory under
`audit/`, which no vault uses. The earlier history becomes an
[archive](#archived-audit-histories).

### Read a recovery as JSON

With `--format json`, a recovery answers one object. `outcome` is `recovered`,
with `history`, `writable`, the `cause` it was refused for, the counts `saved`
and `settled`, `log_missing` and `missing_records`. For a new history it is
`started_new`, with `history`, `writable` and `replaced`, which holds the earlier
`history`, `cause`, `detail`, `directory`, `files` and `unsaved_outcomes`.
`writable` is `false` only when the change of the registry file could not be
confirmed on the disk. Each write then confirms it first.

A refusal is `vault/audit-recovery-refused`, with the reason in
`detail.refused.kind`:

| `kind` | Exit | Meaning |
|---|---|---|
| `unusable` | 24 for `busy`, otherwise 25 | The history cannot be used, for `trouble.cause`. `directory` is where its files are. Without `history` and `directory`, the cause kept an approved new history from being made, or the registry file from being read. |
| `new_history_unapproved` | 22 | `replaced` is what would stop, and `approval` is the token. |
| `approval_stale` | 22 | The token given does not match. `replaced` and `approval` are what stands now. |
| `recovery_is_enough` | 22 | The history can be used. Recover it instead. |
| `no_history` | 22 | The vault has no history yet. Its next change makes one. |

`host/maintainer-contended` (exit 24) means that another host maintains the
vault. Recover it through that host.

## Read the audit history

`norn audit` lists what Norn did to a vault, newest first. Each **record** is
one change that Norn made or refused. A **mark** is an event such as a gap in
the history. [Audit history](audit.md) says what is recorded and what is not:
an edit made outside Norn never is.

```sh
norn audit --vault notes
norn audit --vault notes --path projects/plan.md --since 2026-12-01
norn audit --vault notes --outcome failed --outcome interrupted --format json
```

It reads the history alone. So it answers while the vault is still being indexed
and while its writes are refused, and no write waits for it. A vault Norn has not
changed yet has no history, and the command says so.

A record shows when it started, its outcome, the command, its ID and its files
with the names of the changed fields. `unknown` means that the host stopped
before it saved the outcome: read the files to learn what they hold now.

### Select records

| Option | Selects |
|---|---|
| `--since`, `--until` | What started from and up to a day or a time. |
| `--path` | Changes to this vault path or to anything in this folder. It is no pattern. A moved file matches by either name. A schema outside the vault matches by its own path. |
| `--record` | One record by its ID, which each answer to a write names. |
| `--outcome` | `complete`, `unchanged`, `refused`, `failed`, `interrupted`, `unknown` or `pending`. Repeat it for any of several. |
| `--history` | The [archive](#archived-audit-histories) with this ID, in place of a registered vault. |

Different options must all match. A gap mark and a recovery mark are shown
whenever the time range includes them, whatever the other options are, so a hole
in the history is never hidden.

**A day or a time without an offset is in the host's time zone.** `--since` a day
starts at its first moment, and `--until` a day includes all of it, however long
daylight saving makes it. Write a time as `2026-12-21T10:30`. With an offset, as
in `2026-12-21T10:30Z` or `2026-12-21T10:30+01:00`, it is taken as written. A
time that the clock shows twice, or skips, is read so that the range is the wider
one. Every time in an answer is in UTC, and you can pass it back as it stands.

A page holds 100 entries unless `--limit` says otherwise, up to 1024. Continue
with the `--cursor` the page prints and the same options. A cursor belongs to its
query and its history, and is refused with any other. Records added later do not
move the page. A page shows each record as it stands when that page is read.

### Read one record

```sh
norn audit --vault notes --record 00112233445566778899aabbccddeeff
```

A list never shows stored text. It says when a record holds some, which is so
only for changes made under
[`--audit-detail full`](#set-what-the-audit-history-stores). Naming the record
shows that text. A text longer than 64 KiB is cut, and so is what goes past 8 MiB
in all. `byte_length` is always the full size. Text that is not UTF-8 is given as
base64, with `encoding` saying so.

A list shows up to 20 targets of a record, those that `--path` names first, and a
named record up to 1,000. `target_count` says how many there are. It also shows at
most 20 of the folders a record made and 20 of those it removed, and a named
record shows all of them. An export writes every target and every folder.

### JSON output

In JSON, `entries` holds objects whose `type` is `record` or `mark`, and `next` is
the cursor. `history` is null for a vault that has none yet. `position` is the
entry's place in the history's order. JSON Lines gives one `row` line for each
entry and a `meta` line.

A record holds `id`, `position`, `started`, `ended`, `command`, `forced`,
`approval`, `outcome`, `cause`, `settled`, `root`, `build`, `detail`, `skipped`,
`folders_made`, `folders_removed`, `holds_text`, `target_count` and `targets`. A
target holds `path`, `outside_path`, `earlier_path`, `change`, `fields`,
`before_hash`, `after_hash`, `result` and `observed`, and `before` and `after`
where text was asked for. `approval` is the [approval](approvals.md) that the
request carried, without the time that one can hold, so it can be the beginning
of the one that was sent. `records` shows it under the same name. What does not
apply is left out. A mark holds `position`, `at`, `mark` and its `facts`. A `command`, `outcome`, `mark` or reason
this build does not know was written by a later one and is shown as it is stored.

A refusal is `host/audit-read-refused`, with the reason in `detail.refused.kind`:

| `kind` | Exit | Meaning |
|---|---|---|
| `unknown` | 21 | No archive has this ID. One that was purged is among these. |
| `live` | 22 | The history belongs to the registered `vaults`. Read it with `--vault`. |
| `unreadable` | 24 for `busy`, otherwise 25 | The history could not be read, for `cause`. The message says what to do. |
| `expired` | 22 | An [export](#export-the-audit-history) had selected a record that is gone since: the age limit deleted it, or a backup without it was put back. |

## Export the audit history

`norn audit export` writes the same selection as JSON Lines, oldest first, with
every target and the whole text a record holds.

```sh
norn audit export --vault notes --output notes-audit.jsonl
norn audit export --vault notes --since 2026-12-01 --outcome failed
norn audit export --history 00112233445566778899aabbccddeeff --output archive.jsonl
```

| Line | `type` | Holds |
|---|---|---|
| First | `export` | `version` (1), `history`, `vault`, `root`, `archived`, `exported`, `max_age_days` and the `selection` with its times in UTC. |
| Each after it | `record` or `mark` | One entry, as a list gives it in JSON. |
| Last | `end` | `entries`, the number of records and marks. |

**An export without its last line is incomplete.** With `--output` the file
appears under its name only when it is complete. Until then it stands beside it,
under a name that ends in `.partial`. A command that is killed leaves that file,
which you can delete. Only the file's owner can open an export. One that exists
is never replaced unless you add `--replace`. `--output` cannot name a file in a
registered vault or among Norn's own files, with or without `--replace`: the
command exits 2 and writes nothing. Without `--output` the export goes to
standard output. There, check for the last line or for exit 0.

The selection is fixed when the export starts. Entries added later are not in it.
A record that was pending then is written as it stands when the export reaches
it. If a selected record is gone first, because the age limit deleted it or a
backup without it was put back, the export fails and says so, and you can start
it again. An export changes no record, and no write waits for it. The host keeps
nothing of an export that is stopped.

MCP has no export. Its `audit` tool pages through the same selection.

## Archived audit histories

`norn vault unregister` keeps the vault's [audit history](audit.md) as an
archive, with or without `--keep-state`. The answer names the archive's history
ID. That ID is the only way to reach it: a vault registered under the same name
later starts a history of its own.

Norn first saves in the history what an archive must still say: each outcome the
host knows, what it sees of a change that was left open, the vault's name and
root, and the age limit. If the history cannot take that for a cause that can
pass, such as a full disk, the vault stays registered and the command stops with
`host/audit-unavailable` (exit 25, or 24 while something holds the history).
Correct the cause and unregister again. A damaged, lost or newer history does
not hold the vault. The answer then warns what the archive lacks, and no age
limit applies to it.

### List the archives

```sh
norn audit archives
norn audit archives --limit 20 --format json
```

Each archive is shown with its history ID, its vault's last name and root, the
number of records, when the oldest and the newest started, and how long it keeps
them. A record past the age limit is not counted, also while it is not deleted
yet. `records` of 0 marks an archive that holds no change, such as a history
that was made and never used. An archive that cannot be read is listed with the
cause. The list changes no file.

To read what an archive holds, pass its ID to
[`norn audit --history`](#read-the-audit-history) or to
[`norn audit export --history`](#export-the-audit-history).

Archives are listed by ID, 100 to a page unless `--limit` says otherwise. When
there are more, continue with the `--cursor` the page prints. In JSON it is
`next`. `contents.state` is `readable` or `unreadable`, and the times are
milliseconds since 1970 in UTC.

An archive goes by the age limit it had when the vault was unregistered. That
limit cannot be changed, and an archive with none is kept until you purge it.

### Purge an archive

A purge deletes one archive for good. No other command deletes a whole history,
and nothing can build it again. First see what it would delete:

```sh
norn audit purge 00112233445566778899aabbccddeeff
```

This deletes nothing and exits 22. It shows the archive, its directory, every
file that would go and a token. To delete exactly that, give the token back:

```sh
norn audit purge 00112233445566778899aabbccddeeff --approve purge-0123456789abcdef
```

`--force` and `--yes` are no options of this command, and it never prompts. MCP
does not offer it.

The token covers that archive alone: its ID, the vault's last name and root, its
age limit and the last entry it was given. A record that expires meanwhile leaves
the token good. The token no longer matches when the archive gets another entry,
when it can no longer be read, or when another file is put in its directory. For
an archive that cannot be read, the token covers the cause and the name and size
of each file.

A purge first marks the archive, which hides it from every list and from `norn
serve --check`. Then it deletes the archive's directory and the files beside it
that have the same ID. If it stops part-way, run the same command again, without
a token, or start the host: either finishes it. A purge follows no link, and it
refuses an archive whose directory holds a folder.

A purge waits while a page, a part of an export or the archive list reads the
archive, and not for the rest of a query or an export. If new reads keep
starting, it keeps waiting. An export that has more parts to read then fails and
says so.

A refusal is `host/audit-purge-refused`, with the reason in
`detail.refused.kind`:

| `kind` | Exit | Meaning |
|---|---|---|
| `unapproved` | 22 | `would_delete` is what would go, and `approval` is the token. |
| `approval_stale` | 22 | The token given does not match. `would_delete` and `approval` are what stands now. |
| `live` | 22 | The history belongs to the registered `vaults`. Unregister first. |
| `unknown` | 21 | No archive has this ID. One that was purged is among these. |
| `failed` | 24 for `busy`, otherwise 25 | The files refused, for `cause`. With `begun` true the archive is hidden for good: correct the cause and run the command again. With `begun` false nothing was deleted. |

## Command aliases

Define shortcuts in the channel's `config.toml`. Each array element is one
argument. The first names a built-in command or another alias.

```toml
[client.aliases]
tasks = ["find", "--eq", "type:task", "--eq", "project:$1"]
mark = ["set", "$1", "--set", "status=done"]
finish = ["mark", "$1", "--yes"]
```

`norn tasks "Release notes" --limit 5` keeps the project name together and
forwards `--limit 5`. Use `$1` through `$9` without gaps and `$$` for a literal
dollar sign; a `$` before anything else is itself. The first element reads
the same way, so `cash$$flow` and `cash$flow` both name the alias `cash$flow`,
but it takes no positional reference: a target stays fixed. Each link in a chain uses its own arguments. Built-in names take
precedence. The CLI reports loops before contacting the host.

**An alias that includes `--yes` can write without prompting.** Here,
`norn finish notes.md` applies the change directly. `norn mark notes.md`
uses the normal preview and approval rules. Changing host settings with
`--config` leaves the channel's alias definitions unchanged.

## Help and connections

Run `norn --version` or `norn -V` to see the version, commit, target and channel.
This works offline even when settings cannot be read. Use `norn --version --format json`
to compare the fields with a [release receipt](release.md).

Run `norn -h` for a summary and `norn vault --help` to list vault commands.
For examples, run `norn count --help` or `norn vault register --help`.
Supply `--config` and `--port` before or after the command to
override the endpoint. `--vault NAME` also goes before or after the command,
on the commands that address one vault, and a command's `-h` lists it only
there. `serve`, `mcp`, `vault register`, `vault list`, `vault resolve`,
`audit archives`, `audit purge`, the `service` and `token` commands,
`completions`, `manpage`, `install` and `self-update` select no vault and
refuse it with exit 2. The refusal names the command and the nearest commands
that take `--vault`, and says why this one does not. On a command that takes
`--format`, the code in the JSON forms is `misplaced-option`. `doctor` takes
`--vault` only with `--recover-audit`; without it, `doctor` refuses the option
with exit 2 and the code `invalid-input`, and says why. The `vault` group also
accepts `--vault` between its name and the subcommand, as in
`norn vault --vault NAME status`, and hands it to a subcommand that takes one;
the group's help does not list it. For a subcommand that takes none, as in
`norn vault --vault NAME list`, the refusal is the same. The `service` and
`token` groups take no `--vault`, so `norn token --vault NAME list` is refused
for the group, without a reason.
A command given `--config` or `--port` only connects: when no
host answers there, it prints the `norn serve` command that starts one. When
this installation holds no token yet and something already listens on the
port, the command sends it nothing and reports the listener instead of a
start command. If another installation's host listens there, run the command as
that installation, with its user and config directory, because `--config` does
not choose the token file; otherwise choose another `--port`.
Attach filenames beginning with a hyphen, as in `--config=-settings.toml`.

While the host builds or checks a vault, the CLI reports progress on stderr,
unless the format is `json` or `jsonl`. It stops waiting after 60 seconds without progress. `--timeout 30s` caps the whole wait,
starting the host included. A host started in the background logs to
`$XDG_STATE_HOME/norn/serve.log` (by default `~/.local/state/norn/serve.log`),
which rotates at 5 MiB and keeps one previous file. Development builds use
the `norn-dev` directory under the same state base. A host started with
`norn serve` logs to its terminal.

## Run the host as a user service

`norn service install` keeps this channel's host running for the current
user: as a systemd user unit on Linux and as a LaunchAgent on macOS. The
service starts at login and runs `norn serve` from this executable's
absolute path, with the channel's configuration, data and state
directories. `--no-start` enables it without starting it now.

```sh
norn service install
norn service status
norn service restart
norn service stop
norn service uninstall
```

| Service | Unit or label | Definition |
|---|---|---|
| systemd | `norn.service` | `~/.config/systemd/user/norn.service`, or under the `XDG_CONFIG_HOME` that `systemctl --user show-environment` reports |
| launchd | `norn` | `~/Library/LaunchAgents/norn.plist`, logging to `$XDG_STATE_HOME/norn/service.log` |

The unit goes where the user manager reads units, which the manager's own
environment decides, not the command's. The definition pins the command's
`XDG_CONFIG_HOME`, `XDG_DATA_HOME` and `XDG_STATE_HOME`, so a service
installed with private directories, beside another installation, serves
those directories and their port. Installations of one channel share the
unit's name, so the channel has one service: a definition that pins
another `XDG_CONFIG_HOME` is another installation's. Every command that
changes something refuses it with exit 22, names the `XDG_CONFIG_HOME` it
serves and leaves the definition and its host as they are; `status`
reports it. Run `norn service uninstall` from that installation before
installing this one.

Development builds use `norn-dev` in each name. The managed host is an
explicit host: when it starts, it takes over an auto-launched host after that
host drains. Run `norn service restart` after an update. A host killed by a
signal, a timeout or a watchdog is restarted; a host that exits with a status,
a panic's exit 101 included, is not. A host that exits by its own decision, for example because another
explicit host serves the channel, is not restarted in a loop. The journal
keeps a systemd service's log: `journalctl --user -u norn.service`.

The service commands act on the managed unit only:

- `start` refuses with exit 22 when a `norn serve` started by hand already
  serves the channel. It leaves that host running and starts nothing.
- `stop` drains the host and keeps the service enabled at login. The next
  vault command starts a background host, as it does with no service.
- `uninstall` stops the service, disables it and removes its definition.
  The executable, the registrations, the data and the tokens stay.
- `status` reports separately whether the service starts at login, whether
  its process runs and whether a verified host answers. It reads only and
  starts no host.

No command writes a token: the host creates the first one when it first
starts. Installing again changes nothing that already stands. After the
executable moves, `install` rewrites the definition and restarts a running
service. A definition that norn did not write, or another installation's, is
left alone with exit 22, and one written by a newer build with exit 25. systemd cannot run an
executable whose path holds `$`, `'`, `"` or `\`, so on Linux the commands
refuse one. With no service manager for
this user, the commands that change something exit 25 and say what to do, and
`service status` exits 0, reporting the manager as unknown: log in to a session that
runs one, or enable lingering with `loginctl enable-linger`. The service
serves the channel's default settings, so the service commands refuse
`--config` and `--port` (exit 2). Set the port in `config.toml` instead.

## Shell completions and the manual page

`norn completions SHELL` prints a completion script for `bash`, `zsh` or
`fish`, and `norn manpage` prints the `norn(1)` manual page in roff. Both are
generated from the command graph of the binary that prints them, so they
offer and document exactly the commands, options and fixed values `--help`
lists, and nothing help hides. They read no settings, start no host, write no
file and take no `--vault`. The same binary prints the same bytes, so print
them again after an update. Redirect each to the location your shell or
`man` reads for your user, creating the directory first if it is missing:

```sh
norn completions bash > ~/.local/share/bash-completion/completions/norn
norn completions zsh > ~/.zfunc/_norn
norn completions fish > ~/.config/fish/completions/norn.fish
norn manpage > ~/.local/share/man/man1/norn.1
```

Bash loads the file through the bash-completion package. Zsh loads `_norn`
from a directory on `fpath`, so add `fpath=(~/.zfunc $fpath)` before
`compinit` in `~/.zshrc`. Fish loads it from its completions directory. Start
a new shell afterward. To try a script in the current shell only, run
`source <(norn completions bash)`, `source <(norn completions zsh)` after
`compinit`, or `norn completions fish | source`. Where `man` does not search
`~/.local/share/man`, add it to `MANPATH`; `norn manpage | man -l -` shows the
page without installing it.

A script completes command names, option names and the fixed values an option
or argument accepts, such as `--format json` or `--watch poll`. It never runs
`norn` while completing, so it offers no vault names or document paths; a
free value falls back to the shell's file completion.

## Development process recovery

`scripts/norn-process` runs Norn's non-shipping process-supervision tool. The
launcher finds the repository from its own path, so callers can use it from any
working directory. It uses `CARGO` when nonempty, otherwise `cargo`.

```sh
./scripts/norn-process reap
./scripts/norn-process report --since-unix-ms 1787266800000
```

`reap` writes one JSON object to stdout. The object contains `found`, `cleaned`,
`refused`, and `errors` counts, plus one entry for each stale registration. A
completed operation exits with status 0, including an operation that cleans or
refuses a group. A group-level error stays in the JSON and produces a nonzero
status. A command-boundary error produces a nonzero status and writes a
diagnostic to stderr.

`report` writes the durable audit events. Without `--since-unix-ms`, the report
contains all events and sets `since_unix_ms` to `null`. With the option, the
report contains events at or after the supplied Unix time in milliseconds and
echoes that value in `since_unix_ms`.

Automation owns the schedule, the report cutoff, and any message produced from
the JSON. The launcher and the `norn-process` binary do not enter Norn release
packages.
