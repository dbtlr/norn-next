---
name: norn
description: Use when the task reads, searches, validates or changes a Markdown vault (folders of notes with YAML frontmatter and wikilinks), when the user names `norn`, or when a directory is a registered norn vault. Teaches the `norn` CLI's commands, filters, the preview-then-apply plan flow, output formats and exit statuses.
license: MIT
---

# norn

`norn` queries and maintains Markdown vaults through one background host. Every vault command asks that host, so answers carry the host's own checks: frontmatter fields, tags, links, findings and schema rules. Prefer it to `grep`, `sed` or hand edits for anything a vault understands (fields, links, headings, moves), because a plan updates every link a change touches and refuses a stale target.

Work in this order: select the vault, read with the filters you need, preview a change, apply the plan you previewed, then read the exit status.

Use `norn --version --format json` to check the installed version, commit, target and channel without starting a host.

## Select the vault

- `--vault NAME` selects a registered vault by name.
- Without it, the command resolves the working directory against the registrations; `-C DIR` resolves `DIR` instead.
- Outside every registration, a vault command exits 21 and prints the exact `norn init` command that sets the directory up. Run that command, or `norn vault register DIR --name NAME`.
- `norn vault resolve` answers "which vault holds this directory". It succeeds for a registered directory and for an unregistered one, which comes back with the name the host suggests. It exits 25 when the directory is under a registered vault whose root directory is missing, and 22 when two registrations reach the same root.
- A vault command starts this channel's host when none answers. `--config PATH` or `--port N` makes the client connect only; with no host there, it prints the `norn serve` command that starts one.
- Global options work before or after the command name: `-C`, `--config`, `--port`, `--timeout` (a hard cap on the whole wait, such as `30s`) and `--no-input`.
- `--vault` also works before or after the command name (`norn vault --vault notes status` too), but only on a command that addresses one vault; its `-h` lists it. `serve`, `mcp`, `doctor`, `vault register`, `vault list`, `vault resolve`, the `service` commands, the `token` commands, `completions`, `manpage`, `install` and `self-update` refuse it with exit 2.

## Commands

Each command has its own `-h` (options) and `--help` (constraints and examples). Help is static and reads no vault.

| Command | Job |
| --- | --- |
| `find` | Read: list documents matching filters. |
| `search` | Read: rank documents against a text query. |
| `get` | Read: one document, section, block or collection page. |
| `count` | Read: count documents, grouped by fields or tags. |
| `validate` | Read: list findings and decide whether matching errors exist. |
| `describe` | Read: what the vault declares and what its documents carry. |
| `new` | Change: create a document by path, creation rule or inbox. |
| `set` | Change: edit frontmatter on one document or every match. |
| `edit` | Change: edit the text of one document. |
| `move` | Change: move a document or folder and update links. |
| `delete` | Change: remove a document and decide what its backlinks become. |
| `rewrite-wikilink` | Change: retarget wikilinks to another document. |
| `repair` | Change: plan fixes for one batch of findings. |
| `apply` | Change: preview or apply a saved JSON plan. |
| `init` | Set up: give a vault a starter schema, registering it first if needed. |
| `doctor` | Diagnose: check the installation and the registry. |
| `vault register` | Registry: serve a directory under a name. |
| `vault unregister` | Registry: stop serving a vault; its documents stay. |
| `vault list` | Registry: list every registration. |
| `vault set` | Registry: change a registration's root, schema file or watch backend. |
| `vault resolve` | Registry: which vault holds the working directory. |
| `vault status` | Registry: where one vault stands, or every vault. |
| `vault reload` | Registry: re-read control files and activate what changed. |
| `vault rebuild` | Registry: build a vault's index again from its documents; recovers a vault a version change withheld. |
| `vault migrate` | Registry: bring schema and configuration files up to date. |
| `serve` | Host: run this channel's host in the foreground. |
| `service install` | Host: run the host as a user service at login, and start it. |
| `service uninstall` | Host: stop the service and remove its definition. |
| `service start` | Host: start the installed service. |
| `service stop` | Host: stop the service; on-demand hosts work again. |
| `service restart` | Host: restart the service, as after an update. |
| `service status` | Host: enablement, service process and verified host, apart. |
| `mcp` | Host: bridge a stdio MCP client to the host. |
| `token add` | Credentials: mint a bearer token under a label. |
| `token list` | Credentials: list stored tokens by label. |
| `token revoke` | Credentials: revoke a token by label. |
| `completions` | Local: print a Bash, Zsh or Fish completion script. |
| `manpage` | Local: print the `norn(1)` manual page. |
| `install` | Local: install a verified release of `norn` with a receipt. |
| `self-update` | Local: update this managed copy to the newest verified release its preference takes. |

## Read

```sh
norn find --vault notes --type note --eq status:draft --col due --sort due
norn search --vault notes 'release plan' --type=note --tag work --explain
norn get --vault notes projects/plan
norn get --vault notes 'projects/plan#Next steps'
norn get --vault notes projects/plan --collection links --limit 20
norn count --vault notes --by status
norn validate --vault notes --summary
norn describe --vault notes --facets declared_field --facets rule
```

- `find` returns paths. Add columns with `--col` (`path`, `fields`, `body`, `links`, `headings`, `blocks`, `tags`, `findings`, or a frontmatter field name); `--all-cols` adds all of them. Order with `--sort path|FIELD` and `--desc`.
- `search` ranks with every rung the vault enables. `--mode lexical` ranks by full text, `--mode semantic` by vectors, `--mode hybrid` by every enabled rung. `--no-lexical` and `--no-vector` drop a rung from the enabled set; they never combine with `--mode` (exit 2). `--min-score=-2` attaches a negative score. `--explain` shows how each hit's score was reached without changing scores, order or cursors. A mode the host cannot serve (for example `semantic` without a vector engine) is refused by the host, not treated as an empty answer.
- `get` reads a structured record (fields, links, headings, tags, findings) and a body that can be truncated; it is not a byte-exact export of the file. Targets read as links do: `note`, `folder/note`, `note#Heading`, `note#^block`. An ambiguous target is refused with its candidates. `--col` limits what comes back; `--collection links|headings|blocks|tags|findings` pages one nested list.
- `count --by KEY` groups by a frontmatter field; repeat `--by` for one group per combination. A document with several values appears in several groups, so group counts do not add up to a document total. Omit `--by` for the total.
- `validate` lists findings (`--kind link/broken`, `--severity error`, `--rule NAME`) or totals them (`--summary`). Exit 4 means at least one matching error exists anywhere in the filtered set, on any page.
- `describe` answers facet by facet (`declared_field`, `observed_field`, `declared_tag`, `path_rule`, `tag_pattern`, `undeclared_tags`, `creation_rule`, `inbox`, `rule`). Run it first in an unfamiliar vault to learn the fields.

### Filters

`find`, `search`, `count`, `validate`, `repair` and `set` share one filter grammar. Repeating filters requires every one (a conjunction).

| Filter | Meaning |
| --- | --- |
| `--eq FIELD:VALUE` | Literal equality. Split at the first colon, so `url:http://x` works. |
| `--not-eq FIELD:VALUE` | Exclude documents whose field holds the value. |
| `--where KEY=VALUE` | Equality, or membership when the value is a bracketed list. |
| `--has FIELD`, `--missing FIELD` | Presence and absence of a field. |
| `--before FIELD:VALUE`, `--after FIELD:VALUE` | Comparison under the field's declared type. |
| `--matches QUERY` | Full-text match. |
| `--path GLOB` | Path glob, such as `'projects/**'`. |
| `--tag NAME` | A vault tag, written without `#`. |
| `--links-to TARGET` | Documents holding a link that resolves to the one document `TARGET` names. |
| `--resolves TARGET` | The document `TARGET` resolves to. `find` and `set` honor it. `count`, `validate` and `search` report it as unsatisfied (exit 3), and `repair` refuses it (exit 2). |
| `--has-finding KIND` | Documents carrying a finding such as `link/broken`. |

After `find`, `search`, `count` or `validate`, use `--FIELD VALUE` or `--FIELD=VALUE` for literal equality. Both `--type note` and `--type=note` mean `--eq type:note`. Brackets stay literal. The host reports an unknown field as unsatisfied (exit 3). A missing value exits 2 before any request.

Command and global options take precedence. Use `--eq tag:work` for a field named `tag` and `--eq fields:x` for the reserved name `fields`. Use explicit filters such as `--eq` or `--where` with `set` and `repair`.

`--where` lists: `--where 'status=[draft,review]'` matches either value, and a one-item list is still membership. Bare items lose surrounding spaces. Double quotes keep spaces and commas: `--where 'title=["Smith, J.","Jones, A."]'`. Quote the whole bracketed value for literal brackets: `--where 'status="[draft]"'`. All items are text, so `001` and `true` stay text. Empty lists, nested lists and missing items exit 2 before any request.

Text beginning with a hyphen: attach it with `=` (`--min-score=-2`, `--content=-draft`), put a positional after `--` (`norn search --vault notes -- -draft`), and keep double quotes inside a full-text term (`--matches='"-draft"'`).

### Vault tags and a field named `tag`

`--tag NAME` and `--by tag` use the vault's tags. To group by a frontmatter field that happens to be called `tag`, write `--by field:tag`. In `--col` and `--sort`, `tag` already names that field; the reserved word there is `tags`, the vault's tags, so a frontmatter field called `tags` needs `--col field:tags` or `--sort field:tags`. The same prefix reaches fields called `body`, `path` and `links`. `--eq tag:x` already means the field, because `--eq` takes a field name.

### Pages and projection

One invocation returns one page; the output says when more rows exist and prints the opaque continuation. Pass it back unchanged:

```sh
norn find --vault notes --path 'projects/**' --limit 50
```

The next page repeats the command with `--cursor` set to the printed value. Change nothing else in the command.

`--limit` takes a positive integer. In `repair`, `--limit` counts findings and finishes the last document. A cursor from a changed vault is reported as moved; read the report before trusting continuation. `--col` is the only projection option.

## Change documents

Every change is a plan, previewed before it is written.

| You pass | Result |
| --- | --- |
| `--dry-run` | Preview. Writes nothing, never prompts. |
| `--yes` | Plan and apply directly. |
| neither, no terminal (an agent's usual case), CI or `--no-input` | Preview. A preview exits 0 and says "Preview … Nothing written." |
| neither, terminal on stdin and stderr | Preview on stderr, then ask whether to apply that exact plan. Default is No, which exits 5. |
| both | Exit 2. |

Output format never grants consent: `--format json` previews exactly as the table does. An approved plan is the exact plan shown; a changed target between preview and approval is refused and nothing is replanned.

Recipe that applies exactly what you reviewed:

```sh
norn set --vault notes projects/plan.md --set status=done --dry-run --format json > preview.json
jq .report.plan preview.json > plan.json
norn apply plan.json --dry-run
norn apply plan.json --yes
```

`--dry-run` on the first line keeps it a preview even at a terminal, where the command would otherwise ask whether to apply. The second line saves the plan from this preview as `plan.json`, replacing any older file of that name; any tool that copies `.report.plan` intact works. Read the dry run before you run `--yes`. `--yes` on a direct command plans and applies in one step; use it once a preview looked right. JSON previews carry `report.outcome: "previewed"` and a `forecast` object; applied reports have no forecast. A forecast is a prediction, so label it that way when you relay it.

```sh
norn new --vault notes projects/ideas.md --content '# Ideas' --dry-run
norn new --vault notes --as task --var project=docs --set status=draft
printf '%s\n' 'Call Sam' | norn --vault notes new --stdin
norn set --vault notes projects/plan.md --set status=done --dry-run
norn set --vault notes --where 'status=[draft,review]' --set-json checked=true --dry-run
norn set --vault notes projects/plan.md --push 'tags="work"' --yes
norn edit --vault notes projects/plan.md --append-to-section 'Next steps' --content 'Review on Friday' --dry-run
norn edit --vault notes projects/plan.md --replace draft --content final --dry-run
norn edit --vault notes projects/plan.md --append-to-section Notes --stdin < update.txt
norn move --vault notes projects/plan.md archive/plan.md --dry-run
norn move --vault notes drafts archive/drafts --dry-run
norn delete --vault notes obsolete.md --rewrite-to projects/current --dry-run
norn rewrite-wikilink --vault notes old-plan projects/plan --dry-run
norn rewrite-wikilink --vault notes 'Old name' 'New name' --dry-run
norn repair --vault notes --kind link/broken --threshold suggested --dry-run
norn apply plan.json --dry-run
```

- `new`: with a path, supply the full text (`--content` or `--stdin`); the host fills required defaults and refuses an occupied path. Without a path, `--as RULE` uses a creation rule and no rule means the inbox, where text becomes the body. Fill fields with repeated `--set FIELD=TEXT` or `--set-json FIELD=JSON`, one spelling per invocation.
- `set`: name one path or filters. `--set FIELD=TEXT` stores literal text (`001` stays text); `--set-json FIELD=JSON` stores a typed value; `--push` appends one list element; `--pop` removes every equal element; `--remove FIELD` deletes a field. Use one kind of change per field; mix kinds in an authored plan for `apply`.
- `edit`: choose one edit: `--replace OLD` (must occur exactly once), `--replace-body`, `--replace-section H`, `--append-to-section H`, `--delete-section H`, `--insert-before-heading H`, `--insert-after-heading H`, or repeated `--edit JSON` objects applied in order. `--content` is literal text; `--stdin` reads piped UTF-8 unchanged.
- `move`: two document paths or two folder paths. The preview lists link rewrites, skipped links and files left behind.
- `delete`: backlinks block deletion. Choose `--rewrite-to TARGET` to retarget them or `--allow-broken-links` to leave them; never both.
- `rewrite-wikilink OLD NEW`: retargets wikilinks vault-wide and keeps anchors, titles and embed markers. An old target that no longer exists selects broken wikilinks to that path.
- `repair`: selects findings with the explicit `validate` filters, plus `--threshold declared|derived|suggested` for how bold the fixes may be (default `derived`). Review `suggested` fixes before applying.
- `apply`: takes one JSON plan from a file, or `-` for stdin. Authored operations or a resolved plan both work: `{"plan":"operations","vault":{"by":"name","name":"notes"},"operations":[...]}`. The plan names its vault; `--vault` must agree. Applying authored operations twice makes a second change; applying a resolved plan twice reports the targets as already landed.
- `--condition JSON` (content hash or expected value) and `--force` exist on the document commands. `--force` allows new schema violations, reports them and still needs approval.

An alias or direct command with `--yes` writes without asking. Do not add `--yes` until the preview reads as intended.

## Set up and diagnose

```sh
norn -C notes init --dry-run
norn -C notes init --yes --name notes
norn init --vault notes --yes
norn doctor
norn serve --check
norn serve --prepare --report report.json
norn install --manifest norn-release-manifest --signature norn-release-manifest.sig --archive norn-x86_64-unknown-linux-musl.tar.xz --release 0.51.0 --bin-dir ~/bin
norn self-update --check
norn self-update --channel nightly
```

- `init` before registration: a preview (always for `--dry-run`, or with no terminal) exits 0, names the directory and suggested name, prints the exact next command and says the schema is not evaluated yet. Nothing is registered or written. `--yes` registers the directory under `--name` exactly, or the suggested name, then writes the starter and reports the name used. At a terminal it asks once; an empty answer exits 5 and changes nothing. The directory must exist.
- `init` after registration: writes `.norn/schema.yaml` when none stands, from a plan you can preview. It never overwrites a schema. Next, turn the starter's commented field hints into declarations.
- `serve --check` asks the binary you run whether it can take over this installation, using its own readers: run the new binary before a version change. It reads the settings, the token file's format, the service definition's format, the installer's receipts (`installations.toml`) and the transition ledger, the registry, and each vault's root, schema, `.norn/config.toml` and derived-index metadata. A receipts file or ledger a later build wrote blocks the check (exit 9). It reads no notes, starts and asks no host, and changes nothing. Each vault is `compatible`, `lossless_work` (the index is rebuilt; embeddings kept), `embeddings_discarded`, `offline` or `blocked`, with the path and next step for each finding. It exits 0 when ready, 8 when a decision is needed (embeddings to discard or an offline root) and 9 when anything blocks.
- `serve --prepare --report FILE` (`-` for stdin), run with the new binary after the user reviewed its `serve --check --format json` report, records the version change for that build's first use, through the running host or, with none, by itself. Approvals are explicit: `--approve-regeneration NAME` once per vault whose embeddings the report would discard, and `--allow-offline` to mark unavailable roots on a downgrade or on a change from an unknown build. Only pass them when the user approved. A stale report (`serve/report-stale`) means check again; `serve/host-unprepared` means the running host must be stopped first. It exits 0 with a receipt and 7 when the outcome is unknown: inspect `vault status` before running it again.
- `install` is what the one-time installer (`scripts/release/install.sh`) runs after the bootstrap verifier accepted a release. It authenticates the release again, has the staged release's own executable run `serve --check` and the preparation (whichever `norn` started the command, so a bare `norn install` from `PATH` judges with the new release), and replaces `norn` in `--bin-dir` (default `~/.local/bin`) in one rename, with a receipt. It never edits shell files, creates no service and starts no host. Without user approval do not pass `--replace-unmanaged` (replace a copy with no matching receipt), `--confirm-downgrade VERSION` (the only way back, to the latest stable release), `--allow-offline` or `--approve-regeneration NAME`. Exits: 9 the release's check blocks or cannot run, 10 the release is not authenticated, its archive cannot be read or its executable is not the build its manifest names, 22 a consent or confirmation is missing, 25 the destination needs attention, 1 the preparation can neither take the channel lock nor reach a running host, 7 an outcome is unknown: after an interrupted replacement run it again with the same release; when the report says nothing was replaced, check `vault status` before running it again. `--latest` is verified at the release origin before a downgrade is allowed. See `docs/install.md`.
- `self-update --check` reports the newest verified release this copy's update preference takes and changes nothing; run it freely. `self-update` replaces the copy it runs from, only when a receipt manages that exact copy, through the same check, preparation and replacement as `install`; a copied or changed copy is told how to install a managed one (exit 25). The preference is stable by default; `--channel nightly` or `--channel stable` records it for the copy. Leaving nightly is a downgrade: the refusal (exit 22) shows both versions, the affected vaults and the command, and only `--confirm-downgrade VERSION` naming that latest stable release goes back. Do not pass `--channel`, `--confirm-downgrade`, `--allow-offline` or `--approve-regeneration NAME` without user approval. A host started on demand is replaced by the new build (with `--port` or `--config` the update only connects, and the next command run without them replaces it); a host the user started, or the user service, keeps serving until it is restarted (`norn service restart`). Exits: 1 the release origin cannot be reached, 10 no release authenticates, and otherwise as `install`. It is never an MCP tool.
- `doctor` checks the config directory, the token file, whether the auto-launched host's private log could be opened (the place to look after a failed command, whose stderr stays one line) and whether a verified host answers, then adds the registry report. It works with no host running, never starts one, takes no `--vault`, and exits 24 with the installation results plus the reason when the registry is unreachable.

## Manage registrations

```sh
norn vault register ./notes --name notes
norn vault list
norn vault status --vault notes
norn vault status
norn vault resolve -C notes
norn vault set --vault notes --watch poll
norn find --vault notes --limit 1
norn vault reload --vault notes --dry-run
norn vault rebuild --vault notes --dry-run
norn vault migrate --vault notes --dry-run
norn vault unregister --vault scratch --keep-state
```

`vault register [ROOT] --name NAME` (root defaults to the working directory; `--schema FILE` reads the schema from another file). `vault set` changes only the fields you pass: `--root`, `--schema FILE`, `--default-schema`, `--watch native|poll`. `vault reload` activates edited control files without asking; `--dry-run` validates them. `vault migrate` follows the plan flow above and reports "already current" when nothing is outdated. `vault status` without `--vault` is the roll-up. Unregistering never touches documents.

`vault set`, `vault unregister` and `vault rebuild` detach an attached vault themselves, so they work right after a read. The host's routine work on the vault, such as a watcher poll, does not stop them: they wait up to five seconds for it. They stop with `host/entry-held` (exit 24) while a request is in flight, while a job such as an attach, a rebuild, an apply or a reload runs on the vault, or when routine work or an idle detach the host had already begun does not finish within five seconds; the message names which. Retry once that work has finished, or once more after work or a detach that did not finish; do not retry in a tight loop.

`vault rebuild` builds the vault's index again from its documents and keeps its embeddings. It never writes a note or a control file, needs no attached vault, and is the recovery for a read refused with `vault/transition-withheld` (`regeneration_unapproved`). Where it would discard embeddings it is refused with `vault/rebuild-refused` (exit 22) until you pass `--approve-regeneration` with the approval its `--dry-run` prints; that approval binds the vault, its root, this build and the discard, and one that no longer matches is refused as `approval_stale`, so run the dry run again. Pass it only when the user approved the regeneration; `--yes` and `--force` never approve it. A `blocked` refusal (exit 25) names a file to repair, which a rebuild cannot fix. A started rebuild runs in the host: follow it with `vault status`.

`vault reload` is the opposite: it needs an attached vault. On a vault nothing has read yet it exits 24 ("not ready"), and asking again does not help. Read the vault once, as the `find` line above does, then reload.

## Run the host and bridge MCP

```sh
norn serve --port 4100
norn --port 4100 mcp
```

- `serve` runs this channel's host in the foreground; it takes no `--vault`. Stop it with Ctrl-C to drain active requests. A background host starts by itself when a vault command finds none, so most work never needs `serve`.
- `service install` keeps a host running as the user's service: a systemd user unit on Linux, a LaunchAgent on macOS. It runs this executable's `norn serve` by its absolute path with the channel's directories, enables it at login and starts it (`--no-start` only enables). Installing again changes nothing. No command writes a token; the host mints its own at first start.

```sh
norn service install
norn service status
norn service restart
norn service stop
norn service start
norn service uninstall
```

- The service commands act on the managed unit only. `start` takes over an auto-launched host; an explicit `norn serve` already running outside the service is reported and left running (exit 22). `stop` drains the host and keeps the service enabled at login; the next vault command starts an auto-launched host as usual. `uninstall` keeps the executable, data, configuration and tokens. `status` reads only and starts no host. A definition that pins another `XDG_CONFIG_HOME` is another installation's service: every command that changes something refuses it (exit 22); run `service uninstall` from that installation first. With no manager for this user, the commands that change something exit 25 with what to do; `status` exits 0 and reports the manager as unknown. The service commands take no `--vault`, `--config` or `--port`.
- `mcp` bridges an MCP client that launches servers as commands (stdin and stdout, one JSON-RPC message per line) to the host's `/mcp` endpoint. Stdout carries protocol frames only; diagnostics go to stderr. Name the vault in each tool call's arguments; the host owns the tools. A message lost with its connection is answered with an error and never resent. `--timeout` bounds each message, not the gap between messages.

## Manage credentials

```sh
norn token add laptop
norn token list
norn token revoke laptop
```

Tokens are named by label: lowercase letters, digits, `.`, `_` and `-`, starting with a letter or digit, at most 64 bytes. The host mints and stores each token in the channel's token file; no command prints a secret. Read a new secret from the token file and hand it to a client through an environment variable. Revocation applies from the next request. The last remaining token cannot be revoked. These commands run on the native route only: MCP clients neither list nor call them, and any holder of a token can call them on the native route.

## Shell completions and the manual page

```sh
norn completions bash > ~/.local/share/bash-completion/completions/norn
norn completions zsh > ~/.zfunc/_norn
norn completions fish > ~/.config/fish/completions/norn.fish
norn manpage > ~/.local/share/man/man1/norn.1
```

Both commands print a file generated from this binary's command graph, so it names exactly the commands and options `--help` lists. They read no settings, start no host, take no `--vault` and are not MCP tools. Create the destination directory first if it is missing. Zsh needs `~/.zfunc` on `fpath` before `compinit`; `man` may need `~/.local/share/man` on `MANPATH`. Print both again after updating norn.

## Output

- Default: human text (`--format table`), the same on terminals, pipes and files. `--format json` is one report object (the host's report as MCP returns it as structured content). `--format jsonl` depends on the report. A paged read (`find`, `search`, `count`, `validate` and the other row-listing reads) prints one `{"type":"row",...}` line per row, then exactly one `{"type":"meta",...}` line holding the rest (continuation, advisories, unsatisfied parts); a stream of rows with no meta line is incomplete, so do not trust it. Every other report (a token or registry listing, `doctor`, a plan preview or result) is one JSON object on one line with no meta line, and is complete as printed.
- A successful report that needs attention keeps its report on stdout and signals through the exit status (3 or 4, or 8 for `serve --check`).
- Warnings (such as an ignored local setting) go to stderr, one per setting: human text, or `{"type":"warning",...}` lines in machine formats. stdout stays the report.
- A failed machine command writes one JSON line to stderr, in one of two shapes (`doctor` and `serve --check` are the exceptions, below). Tell them apart by `class`, which only a host refusal has.
  - A host refusal: `{"error":{"code":...,"message":...,"detail":...},"class":...}`. It keeps the host's full error.
  - A local failure (a usage error, a `--timeout` that ran out, a lost connection): `{"error":{"code":...,"exitCode":...,"message":...,"hints":[...]}}`, with no `class`. It has no `detail`, except on exit 7 after a resolved plan was submitted, where `detail.plan` holds that plan.
- A failed command leaves stdout empty, with one exception: a command with two stages keeps a completed first stage there. When `init` registers a directory and then fails, stdout holds the registration and stderr the error.
- `doctor` reports on stdout even when it fails: with the registry unreachable it exits 24, prints its installation report on stdout in every format, and writes nothing to stderr. Read stdout.
- `serve --check` reports on stdout at every exit: a blocked check (exit 9) prints its whole report on stdout and writes nothing to stderr. Read stdout.
- Absent values and the literal text `null` display differently in human output; trust the typed JSON when it matters.

## Exit statuses

| Exit | Meaning | Next step |
| --- | --- | --- |
| 0 | Complete success, zero matches, or a preview | Continue. A preview needs `--yes` or `apply` to write. |
| 1 | Local runtime or output failure | Read stderr; fix the environment and retry. |
| 2 | Invalid request, found locally or by the host | Fix the command. Nothing was changed. |
| 3 | Answer with unsatisfied parts | The report is valid. Read `unsatisfied` (for example an unknown field), then correct the request. Distinct from an empty answer, which exits 0. |
| 4 | `validate` found matching errors | Read the findings; the report is complete. |
| 5 | Declined | Nothing was written. |
| 6 | Write interrupted; some changes landed | Read `error.detail.landed` and `.cause`; save `error.detail.plan`, preview it with `norn apply FILE --dry-run`, then finish with `--yes`. |
| 7 | Write outcome unknown | For a document write, never repeat the operation. Recover the plan from `.error.detail.plan` (JSON or JSONL stderr), inspect the targets, then `norn apply FILE --dry-run` and `norn apply FILE --yes`. A resolved plan you submitted is always there. After raw operations (a direct `set --yes`, for example) a local failure carries no plan, so inspect the vault first; a host refusal `host/apply-outcome-unknown` carries the plan the host resolved. For `token add`, `token revoke` and a registration change there is no plan: check with `norn token list` or `norn vault list`, and ask again only if the change is absent. |
| 8 | `serve --check`: a decision is needed | Embeddings would be discarded or a vault root is offline. Report the affected vaults to the user. |
| 9 | `serve --check`: blocked | Read stdout: each finding with level `refusal` (shown as `refused` in text), its `path` and its `remedy`. Do not replace the installed binary. |
| 20 | Unauthorized | The token file or `--config` does not match the host. Run `norn doctor`. |
| 21 | Missing | Unknown vault, a directory outside every registration, or a token label that is not stored. Run the setup command printed, or fix the name. |
| 22 | Conflict | The current state refuses the request: in a vault, a taken path, backlinks, a drifted target or an unresolved operation, so re-preview and choose again; for tokens, a label already taken or an attempt to revoke the last token. |
| 23 | Too large | Narrow with filters, `--limit` or `--col`. |
| 24 | Unavailable | Read the message. Usually the same request succeeds later; `doctor` shows why. A timed-out read or preview is 24. For `vault set` and `vault unregister`, the message names what holds the vault; retry once that has finished (see Manage registrations). |
| 25 | Operator action needed | A setting, file or permission must change, such as a token file the host cannot write or a registered vault whose root directory is missing; asking again will not help. Report it to the user. |
| 26 | Host defect | Report it. |

Exits 6 and 7 outrank the general fault classes. After a document write that exits 7, never rerun the original command; re-applying a resolved plan can redo a change someone has since undone, so inspect first. A token or registration change is checked with its list command instead, as the table says.

## Aliases

An alias is a TOML array of strings in the channel's `config.toml` (`$XDG_CONFIG_HOME/norn/config.toml`; development builds use `norn-dev`):

```toml
[client.aliases]
tasks = ["find", "--eq", "type:task", "--eq", "project:$1"]
mark = ["set", "$1", "--set", "status=done"]
finish = ["mark", "$1", "--yes"]
```

```sh
norn tasks "Release notes" --limit 5
norn mark projects/plan.md
```

`norn tasks "Release notes" --limit 5` passes `project:Release notes` as one argument, then `--limit 5`. `$1` through `$9` fill from the following arguments without splitting, and `$$` is a literal `$` (the first element reads `$` the same way, so it can name an alias such as `cash$flow`, but never takes `$1`); the highest position used decides how many are consumed, and chains expand (`finish` runs `mark` then the built-in `set`). Built-in names are reserved, loops are rejected before any request, and a bad alias leaves the built-ins working. An alias containing `--yes` writes without prompting, exactly as on the command line. The alias table comes from the channel's `config.toml` and does not follow `--config`.

## Help

`norn -h` and `norn <command> -h` give orientation and the option list; `--help` adds constraints, how options combine and short examples. A bare `norn` shows the full root help. Reach for `--help` when an option's combination rules matter.
