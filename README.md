# ![Norn](docs/assets/norn-banner.svg)

Norn helps you and your agents search, edit, and repair a Markdown vault.
A vault is a folder of Markdown files. Keep writing in Obsidian or your
favorite editor. Norn watches the folder and keeps a local index of the
text, headings, links, tags, and frontmatter.

Work from the [command line](docs/cli.md) or give Claude Code, Codex, or
another agent read and write access through Norn’s built-in
[Model Context Protocol (MCP) server](docs/mcp.md). You and your agent can
read a single section, check the whole vault against your rules, and
preview edits before writing.

[Try Norn](#try-it-on-your-vault) · [Full-text and semantic search](#search-your-vault) · [Read and write over MCP](#work-with-an-agent-over-mcp)

## How many drafts do I have?

In [a vault of 25 notes](https://dbtlr.com/projects/norn/), nine have
`status: draft`. Three of those are memos. What happens when you count
only articles?

```console
$ norn count --eq type:article --by status
  by status
    (missing)    ··········   1
    "draft"      ··········   6
    "published"  ··········  12

$ norn find --eq type:article --missing status
path  articles/night-trains.md

1 record
```

Six articles are marked as drafts. Should *Night trains* be the seventh?

If only the author knows, leave the status open. If a missing status
always means “draft” in your vault, write that convention down once.
This rule in `.norn/schema.yaml` applies to articles in any folder.

```yaml
version: 1
rules:
  articles:
    match: {frontmatter: {type: article}}
    required:
      status: {default: draft}
```

Reload the vault schema, check which articles break the rule, and preview
only the fixes you declared.

```sh
norn vault reload
norn validate --rule articles
norn repair --rule articles --threshold declared --dry-run
```

The preview starts with the change it would make.

```text
Preview for notes. Nothing written.

  ~ set field  articles/night-trains.md      status: "draft"

1 change
```

In a terminal, run the repair without `--dry-run` to review a fresh plan
and approve it at the prompt. After applying the change, the same count
returns seven drafts and twelve published articles.

You decide how far repair can go. By default, Norn also includes fixes
with a single provable answer. Guesses, such as a similar filename for a
broken link, require `--threshold suggested`. Norn explains what it skipped.
Norn checks rules and plans repairs without a language model.

## Search your vault

You remember a reference to the spring timetable, but which article
mentioned it? Search the text of your articles, then read just the section
you need.

```sh
norn search 'spring service' --eq type:article --explain
norn get 'articles/night-trains#Sources'
```

The first command ranks the matches and shows how each scored. The second
reads the Sources section of *Night trains*. To match a field, tag, or link
exactly, use [`find`](docs/cli.md#read-documents).

**Semantic search is in development.** It’s designed to find related ideas,
so a search for “overnight rail travel” could surface an article about
sleeper trains. Hybrid search combines that ranking with full-text results.

The current `norn serve` build provides full-text search only. The default
[hybrid mode](docs/cli.md#search-documents) uses whichever methods are
available. Requesting `--mode semantic` returns `engine/not-enabled` because
this build has no semantic engine.

## What else changes when I move an article?

A reading list links to *Night trains* twice. One link points to the whole
article. The other jumps straight to its sources.

```sh
norn find --links-to articles/night-trains
norn move articles/night-trains.md archive/night-trains.md --dry-run
```

The preview includes both edits to `reading.md`. The wikilink keeps its
heading and the label readers see.

```diff
-[[articles/night-trains#Sources|Sources]]
+[[archive/night-trains#Sources|Sources]]

-[Ticket prices](articles/night-trains.md)
+[Ticket prices](archive/night-trains.md)
```

Norn checks the files and links a plan depends on before it writes.
If someone edits a target and the plan no longer fits, review a new preview.
An interrupted write can leave some files changed. The
[recovery guide](docs/cli.md#apply-a-saved-plan) explains how to check
what landed.

## Work with an agent over MCP

> Find the article about night trains. Check its sources, then show me
> what would change if we moved it to the archive. Wait for my approval.

Any MCP agent that supports Streamable HTTP and bearer authentication can
[connect to Norn](docs/mcp.md) and read and write your registered vaults.
It can create a note, update frontmatter, edit a section, or repair broken
links without direct filesystem access.

For this request, an agent can use `search` and `get` to bring just the
relevant text into the conversation. It can then call `preview` to
show you the proposed move and link edits. After approval, it can
[call `move` with the approval](docs/mcp.md#preview-a-move-and-approve-it),
which writes only what you reviewed, then run `validate` to check the result.

Choose a client you trust with write access. The `preview` tool leaves
files alone. The write tools, including `move` and `repair`, write
immediately when they are called without an approval. For agents working in a shell, use `--format json` for
structured results and `--dry-run` to preview changes.

## Try it on your vault

This version of Norn is in development. Build it from this checkout with the
[pinned Rust toolchain](rust-toolchain.toml).

```sh
cargo build --locked -p norn
export PATH="$PWD/target/debug:$PATH"
```

From the folder that holds your Markdown files, register the vault once.
You can explore an existing vault before you write a schema.

```sh
norn vault register . --name notes
norn describe --facets observed_field
norn validate --summary
```

Norn starts a local host on demand. It watches your files and updates a
searchable index as you edit. Your Markdown stays where it is. Run
commands inside the vault or pass `--vault notes` from another directory.

The [CLI guide](docs/cli.md) covers creating documents, editing a section,
updating frontmatter across many files, and repairing broken links.
Read [what Norn protects](docs/principles.md) and
[how Norn works](docs/architecture.md).

[MIT license](LICENSE)
