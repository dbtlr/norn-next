# <img src="../icons/app.svg" width="40" alt=""> Connect an MCP client to Norn

`norn serve` hosts your registered vaults on a loopback port. Besides its own
wire route, it serves the Model Context Protocol (MCP) at `POST /mcp`. Any
MCP client that speaks Streamable HTTP can list norn's tools and call them. This
page says where to point the client, how it authenticates, and what to expect back.

## Reach the endpoint

The endpoint is `http://127.0.0.1:<port>/mcp`. The host listens on the loopback
address only. The port depends on the channel the host was built for:

| Channel | Default port | State directory name |
|---|---|---|
| Live (released builds) | 28471 | `norn` |
| Dev (development builds) | 28472 | `norn-dev` |

Start the host with `norn serve`. It stays in the foreground. To use another port,
pass `norn serve --port <port>`, or set `port` under `[endpoint]` in the channel's
`config.toml`.

The two channels share no files, so a dev client never reaches a live host's
tokens or port by accident.

## Authenticate with a bearer token

Every request to `/mcp` carries `Authorization: Bearer <secret>`. The secret
comes from the channel's token file.

### Where the file is

| Channel | Path |
|---|---|
| Live | `$XDG_CONFIG_HOME/norn/tokens.toml` |
| Dev | `$XDG_CONFIG_HOME/norn-dev/tokens.toml` |

When `XDG_CONFIG_HOME` is unset or is not an absolute path, use `~/.config` in its
place.

The host creates the file the first time it starts, with one token labelled
`default`. Read the secret from there.

### What the file holds

```toml
version = 1

[tokens.default]
secret = "3f9a1c0b…"
created = 1753900000
```

- `version` is `1`.
- Each `[tokens.<label>]` table is one token. A label is lowercase letters,
  digits, `.`, `_` and `-`, starts with a letter or digit, and is at most 64 bytes.
  Quote labels containing a dot: `[tokens."my.client"]`. Unquoted
  `[tokens.my.client]` creates nested tables; the resulting `my` entry lacks
  `secret`, so the whole token file is refused and every client is locked out.
- `secret` is the token's bytes written as lowercase hex. Send the hex string itself
  as the bearer.
- `created` is the Unix time in seconds that the token was written down.

The file must be mode `0600`, in a directory of mode `0700`. A file or directory
that others can reach is refused, not repaired, because its secrets have already
been exposed.

### Give a client its own token

To give one client a token of its own, ask the running host to mint one under a
label, then read its secret from the token file:

```sh
norn token add my-client
```

The host draws 32 random bytes, stores them under `[tokens.my-client]`, and
accepts the token from the next request on. The command reports the label, when
the token was created and the token file's path; it never prints the secret.
`norn token list` shows every label with its creation time, and `norn token
revoke my-client` removes the token. The host refuses a revoked token from the
next request on, with no restart. A label already in use is refused, and so is
revoking the last token, because that would refuse every client, the command
line included. Add another token first.

The command line sends `token_add`, `token_list` and `token_revoke` over
the host's authenticated native route. It also uses that route for
`transition_prepare` when you run `norn serve --prepare`, and for
`vault_set_audit` when you change a vault's audit settings with
`norn vault set`, and for `vault_recover_audit` when you
[recover an audit history](cli.md#recover-an-audit-history) with `norn doctor`,
for `audit_export` when you [export one](cli.md#export-the-audit-history), and
for `audit_purge` when you [delete an archive](cli.md#purge-an-archive).
MCP refuses all eight as unknown tools. Any client with a
valid token can send the same requests on the native route. Give a token only
to a client you trust to manage tokens, prepare version changes, decide
what the [audit history](audit.md) stores, and replace or delete one.

The local commands `serve`, `mcp`, `service`, `completions`, `manpage` and
`install` have no MCP tools. `completions` and `manpage` generate files from the CLI grammar,
and `install` replaces this machine's executable.

You can also add a table by hand. A table needs all of its fields:

```toml
[tokens.my-client]
secret = "<output of: openssl rand -hex 32>"
created = <output of: date +%s>
```

Use 32 random bytes (64 hex characters) for the secret, as the host does when it
mints one. The host accepts a shorter secret, but `/mcp` has no rate limit, so a
short secret can be guessed by any local process. The host notices the change and
accepts the new token without a restart.

Edit the file with care. The host reads it whole, and an entry it cannot read, such
as one without `created` or with a secret in upper-case hex, makes every request
from every client fail with `500` and the error `serve/token-file-unreadable` until
the file is fixed. The host log names the entry and what is wrong with it. Fixing
the file restores service without a restart.

### When the bearer is wrong

A missing, stale or revoked bearer gets a plain `401` with a short JSON error body. It
carries no `WWW-Authenticate` header and no OAuth discovery metadata. norn's one kind
of caller authenticates with a static token from a file, and an MCP client that
starts OAuth discovery after a 401 reports a confusing error instead of the real
cause. If a client reports a failed OAuth flow against norn, the token is the
problem: read the file again.

## Add the server to a client

The client needs the URL and the header. Keep the secret out of command lines:
other local users can read a running command's arguments, and the shell keeps them
in its history. Give it to the client through an environment variable instead. For
example, with Claude Code, put this in the project's `.mcp.json`:

```json
{
  "mcpServers": {
    "norn": {
      "type": "http",
      "url": "http://127.0.0.1:28472/mcp",
      "headers": { "Authorization": "Bearer ${NORN_TOKEN}" }
    }
  }
}
```

and set `NORN_TOKEN` in the environment the client starts from, for example from the
dev channel's `default` token (requires Python 3.11 or later for `tomllib`):

```sh
export NORN_TOKEN="$(python3 -c 'import os, tomllib; base = os.environ.get("XDG_CONFIG_HOME", ""); base = base if os.path.isabs(base) else os.path.expanduser("~/.config"); print(tomllib.load(open(os.path.join(base, "norn-dev", "tokens.toml"), "rb"))["tokens"]["default"]["secret"])')"
```

Other clients that take a URL and custom headers work the same way. Keep the secret
out of files you share or commit.

## Bridge a stdio client with `norn mcp`

Some MCP clients start each server as a command and talk to it over stdin and stdout.
For those, run `norn mcp`. It forwards each message to the host's `/mcp` endpoint and
writes the host's answer back, so the tools, their answers and their errors are the same
as over HTTP. For example, with Claude Code, put this in the project's `.mcp.json`:

```json
{
  "mcpServers": {
    "norn": {
      "command": "norn",
      "args": ["mcp"]
    }
  }
}
```

The bridge has these advantages over the HTTP entry above:

- **No token in the client's configuration.** The bridge reads the channel's token file
  itself. It always presents the `default` token, or the first label in order when there
  is no `default`, so a stdio client has no token of its own to revoke.
- **The host is verified first.** Like every norn command, the bridge runs the hello
  before it sends the bearer, on every connection it opens.
- **A host starts when none answers.** The bridge can start the channel's host on
  startup and again after an idle exit. Only at startup can it replace a verified
  on-demand host of a different build. It never replaces an explicitly started host.
  With `--port` or `--config`, it only connects, for example
  `"args": ["--port", "4100", "mcp"]`.

The bridge reads one JSON-RPC message per line and writes one per line. It writes nothing
else on stdout; diagnostics go to stderr. It serves both protocol revisions: it sends the
headers each message needs, including the version a 2025-11-25 `initialize` negotiated.

What the bridge answers itself:

- **A lost connection.** If the connection to the host is lost after a message was sent,
  or no answer comes within `--timeout` (60 seconds without it), the bridge answers that
  request with error `-32603`. The error's `data` holds a `serve/outcome-unknown` envelope
  and its class: the call may have run. The bridge never sends the message again. It opens
  a new, verified connection for the next message. Send a write that carried `approve`
  [again, unchanged](#after-a-lost-reply). Check the vault before you repeat any other
  call that changes it.
- **No host.** A message that could not be sent gets `-32603` with no `data`. With
  `--port` or `--config`, if no host answers when the bridge starts, it exits with status
  24 and says why on stderr. Without them, it starts the channel's host first.
- **A different build on reconnect.** The bridge leaves the host running and sends
  it no MCP message, even if the bridge just started it. A request gets `-32603`
  with no `data`, saying it was not sent. A notification gets a diagnostic on stderr
  only. The bridge stays open for the next message. Restart the bridge with the same
  build as the host, usually by restarting the MCP client.
- **A refusal before the host reads the message**, such as `503` when the host is busy or
  draining: `-32603`, with the host's envelope and its class in `data`.
- **A message over 256 MiB**: `-32600` with no `id`. The bridge does not hold the message
  in memory.

`--timeout` limits each message, not the time between messages. The bridge forwards one
message at a time, in order. When stdin ends, the bridge writes every pending answer and
exits with status 0.

## Protocol revisions

`/mcp` serves two revisions, and it tells them apart message by message:

- **2025-11-25.** The client sends `initialize` first. The host answers with this
  revision's version, its capabilities (tools only), its name and build and its
  [instructions](#instructions-for-the-model). The client then sends
  `MCP-Protocol-Version: 2025-11-25` on every later request. A request without
  that header is refused with a `400`.
- **2026-07-28.** There is no `initialize`. Every request carries the protocol
  version and the client's capabilities in `params._meta`, plus the
  `MCP-Protocol-Version` and `Mcp-Method` headers (and `Mcp-Name` on a tool call).
  `server/discover` answers the supported versions and the same instructions.

Neither revision has a session. The host never issues an `Mcp-Session-Id`, keeps
nothing between requests, and sends no message of its own. Every answer is plain
JSON, never an event stream. A client that sends `Mcp-Session-Id` or `Last-Event-ID`
is served as if it had sent neither.

Also:

- `GET` and `DELETE` on `/mcp` answer `405`. Only `POST` is served.
- A request carrying an `Origin` header is refused with `403`. Browsers are not served.
- A notification, such as `notifications/initialized`, is accepted with `202` and
  has no effect.

### Instructions for the model

Both opening answers carry `instructions`, a short text a client can give its
model before it loads any tool. It says how to choose a vault, read it, preview
a change, get approval and write what was reviewed, what to do after a lost
reply, and how to check for a failed or partial answer. Clients shorten this text, some to 512 characters, so
the whole path to a safe write comes before that point. The text is the same for
every caller. Each tool's description covers its own use.

## The tools

`tools/list` returns all 30 tools in one page. Two of them, `preview` and `help`,
belong to MCP alone. Every served verb has a tool of its own except the eight
native-only verbs `token_add`, `token_list`, `token_revoke`, `transition_prepare`,
`vault_set_audit`, `vault_recover_audit`, `audit_export` and `audit_purge`. The
host prepares the list once at startup. It is the same for every caller and
changes only when the host restarts. Under 2026-07-28 it carries `ttlMs: 300000`,
which tells a client it may reuse the list for five minutes. After a restart onto
a new build, a client may see the old list for up to that long.

### Name the vault

Tools that work on one vault take its registered name:

```json
"vault": {"by":"name","name":"notes"}
```

This is the only form the input schemas describe, because every client pays
for the list in model context. The host also accepts
`{"by":"resolved","registration":{…}}` with the full `registration` a
`vault_resolve` or `vault_status` answer returned. That form pins the call: if
the name now serves a different registration, the host refuses with
`host/registration-changed`. A client that checks arguments against the listed
schema before it sends them refuses this form itself. Use it only from a client
that sends arguments as given.

A resolved plan carries its own `vault`, in either form. Leave it as Norn
returned it.

### Ask for one guide

The MCP-only `help` tool works over HTTP and stdio. It requires the same
authentication as other tools. It reads no vault, runs no operation and
grants no access to the tools it describes. Check which tools your client
offers before following an example.

Call `help` with `{}` for the topic names in `structuredContent.topics`.
The input schema lists the same choices. Pick one topic for the job.

| Topic | Use it to |
|---|---|
| `select` | Identify a registered vault and use its name |
| `read` | Read one field, a section, several notes or a whole file and detect truncation |
| `filter` | Filter documents, check for partial answers and continue a page |
| `repair` | Validate, preview a batch and write the approved fixes |
| `edit` | Preview text or field changes and use `validate` to check links after applying |
| `control` | Confirm a starter schema or migration with the preview's approval |
| `recover` | Inspect a failed or interrupted write before continuing |

For example, call `help` with `{"topic":"repair"}`. Read the returned
`guide` and use each example's `name` and `arguments` with `tools/call`,
substituting your vault and selection. An unknown topic returns a tool
error listing the choices. For a text-only client, parse `content[0].text`
as JSON to get the same object.

### Continue a page

Pass `next` or `cursor` as `after` with the same query. What neither chooses nor
orders the rows can change: `limit`, `columns`, the `explain` of a search and the
`threshold` of a repair. Other filters, search text, selectors, groupings or facets
are refused as `request/cursor-not-taken`. Another `sort` or search ranking is
refused as `vault/cursor-order-changed`. After either, call again without `after`.
A cursor from an earlier build records no query, so other filters are not refused
then: repeat the query with care.

Send the same `vault`, because it is not checked. A read continued in another vault
has `epoch` in `moved`. A repair says nothing, and starts part-way through.

### Preview and apply

One read-only tool, `preview`, reviews any change before it is written. Ten tools
write: `apply`, `set`, `edit`, `new`, `move`, `delete`, `rewrite_wikilink`,
`repair`, `init` and `vault_migrate`.

1. Call `preview`. Name the write tool in `action` and give that tool's own
   arguments in `arguments`. Nothing is written.
2. Read every change and every warning in `structuredContent.report.review`, and
   get approval for them.
3. Call the write tool with the same arguments, and the review's `approval` as
   `approve`. Norn plans the change again and writes only if it is the one that
   was reviewed.

Without `approve`, a write tool plans the change and writes it immediately.

If your client called `vault.repair` in legacy Norn, do not only remove the
prefix. That tool planned a repair and wrote nothing. Without `approve`, `repair`
writes immediately, with no preview. With it, `repair` writes only if the plan is
still the one that was reviewed. [Move agents and MCP
clients](migration.md#move-agents-and-mcp-clients) maps the calls and the tool
grants.

`preview` does not repeat what each action takes. The input schema of the write
tool describes the arguments. `mode` is not one of them, because the tool you call
decides whether anything is written. `approve` has no place in a preview. A
call that holds either is refused, naming the write tool, and so is a call whose
arguments the write tool would refuse.

**A review without an `approval` cannot be applied.** Change the request and
preview again. If the vault changed after the preview, the write is refused as
`vault/approval-refused` and writes nothing. Its `error.detail.fresh` says what
planning the request gives now: usually a new review with an approval of its own.
[Reviews and approvals](approvals.md) is the full contract.

#### After a lost reply

If no reply came to a write that carried `approve`, send the same call again with
the same `approve`. Norn does not make a change again that still stands.

| Answer to the second call | What became of the first |
|---|---|
| The write's own answer | It wrote nothing. The change is made now. |
| `report.outcome` is `already_applied` | It made the change. `report.attempt` gives its audit record and every file. |
| `vault/approval-refused` with `error.detail.earlier` | See below. Nothing more was written. |
| `vault/plan-refused` | Not said. Something stands in the way of a resolved plan that you sent. Look at the files. |
| `vault/approval-refused` without it | Norn found no such call that wrote a file. It looks only at records within the age limit, of the vault's folder and history as they are now. Look at the files if any of those changed, then review `error.detail.fresh`. |

`earlier.known` says how much is known of a first call that does not answer this
one:

- `recorded`: it stopped part-way, or Norn cannot say what it wrote. Where its
  `outcome` is `complete` or `unchanged`, it finished, and the approval was given
  for another request. That does not say whether the change you ask for now was
  made. `earlier.attempt` gives its audit record and what became of each file.
  For a host that stopped, `observed` says what the file held later, not who
  wrote it.
- `unchecked`: the audit history could not say, for the reason in `detail`. The
  first call may have written its files. `record` names its record where there is
  one.

In both cases look at the files before you approve what `error.detail.fresh`
offers: it can add the same text again. A write without `approve` has no such
protection. Check the vault before you repeat one.

**Answers are short.** A preview answers with a review, and a write that lands
says which files it wrote, its warnings and its audit record. A review shows the
value a field gets, and neither repeats the note text you sent. For the resolved plan and its forecast, set `answer` to `full`:

```json
{
  "action": "set",
  "answer": "full",
  "arguments": {
    "vault": {"by": "name", "name": "notes"},
    "path": "projects/plan.md",
    "changes": [{"change": "set", "field": "status", "value": "done"}]
  }
}
```

The approval of a full preview is in `structuredContent.report.approval`. A write
tool takes `answer` among its own arguments. So does a preview, inside `arguments`,
but give it in one place only. A write that is interrupted or fails holds the full
plan in either form, because finishing it needs the plan.

For `apply`, the `plan` argument takes either of two objects.

- **Write a plan** with `"plan": "operations"`. The input schema describes
  each operation kind, its fields and the conditions you can supply.
- **Return a resolved plan** with `"plan": "resolved"`, such as the
  `error.detail.plan` of an interrupted write or the `report.plan` of a full
  preview. Pass the entire object unchanged. The input schema lists its allowed
  and required keys. The host checks every nested value, including the
  transitions and conditions.

A frontmatter value can nest [at most 50 lists and
maps](cli.md#depth-of-field-values).

When sending [JSON field values](cli.md#numbers-in-json-field-values),
quote numeric identifiers to preserve their digits. Integers must fit the
signed 64-bit range, including in conditions and plans. Preserve number
spellings when you repeat a previewed call or return a resolved plan. For
example, if a preview sets a field to `1.0` and you then send `1`, the change is
no longer the one that was reviewed. Norn refuses it and writes nothing.

A write names the change's audit record in `report.record.id`, and an
error that answers a write names it in `error.record.id`. `record.unsaved` means
that the history could not take the outcome. It does not mean that the change
failed. If the history cannot take the change itself, the call is refused as
`host/audit-unavailable` and writes nothing. See
[the causes and remedies](cli.md#read-what-the-audit-history-holds-of-a-change).

### Read what Norn changed

`audit` lists the changes Norn made or refused in one vault, newest first:

```json
{"vault":{"by":"name","name":"notes"},"path":"projects/plan.md","since":"2026-12-01"}
```

Give exactly one of `vault` or `history`, an archive's ID from `audit_archives`.
Filter with `since`, `until`, `path`, `record` and `outcomes`. A day or a time
without an offset is in the host's time zone. Gap and recovery marks obey the
time range and no other filter. For another page, pass `next` as `after` with
the same filters.

A list holds no file text. `holds_text` says that a record stores some, and naming
that record in `record` returns it. A text was cut where it holds fewer bytes than
`byte_length`: decode it first where `encoding` is `base64`. `target_count` says
how many targets there are when `targets` holds fewer. A list shows at most 20 of
the folders a record made and 20 of those it removed. The
[CLI guide](cli.md#read-the-audit-history) describes every field and limit. There
is no export over MCP: page through the same selection.

### Guard a write with a read

Add `{"col":"content_hash"}` to the `columns` of `find` or `get`. Each row
then carries `content_hash` as `{"state":"known","value":"sha256:…"}`, or
`unknown` with its reason. Pass the value unchanged in the `conditions` of a
write tool:

```json
{"condition":"content_hash","path":"projects/plan.md","hash":"sha256:…"}
```

The write is refused if the file’s bytes changed since that row was indexed.
A `cat` report carries `content_hash` as the bare token instead, for exactly
the text beside it.
[Guard a write with the content hash](cli.md#guard-a-write-with-the-content-hash)
states what the token covers.

### Guard a write with the notes that match

A content hash guards one known file. To refuse a write when a second note
claims the same id, require the exact set of matching notes instead. Add it
to `conditions`, or to an operation’s `conditions` in an `apply` plan:

```json
{"condition":"match_set","match":{"by":"fields","eq":[{"key":"id","value":"T-41"}]},"expected":["tasks/T-41.md"]}
```

A mismatch refuses the whole plan as `vault/plan-refused` before anything is
written. `structuredContent.error.detail.checks` says which paths are missing
or unexpected:

```json
{"check":"match_set_differs","match":{"by":"fields","eq":[{"key":"id","value":"T-41"}]},
 "expected":{"paths":["tasks/T-41.md"],"total":1},
 "found":{"paths":["archive/T-41.md","tasks/T-41.md"],"total":2},
 "missing":{"paths":[],"total":0},
 "unexpected":{"paths":["archive/T-41.md"],"total":1}}
```

[Guard a write with the notes that match](cli.md#guard-a-write-with-the-notes-that-match)
gives the other forms of `match` and how to retry. A note saved and closed before
the call is always counted. For that the call can wait up to five seconds, and is
then refused as `match_set_unknown` if Norn could not tell. That page also says
what is not promised: a file saved after the last look, and one that the operating
system does not report.

### Read several documents

`get` takes `targets`, a list of 1 to 100, in place of `target`. Give exactly
one of the two:

```json
{"vault": {"by": "name", "name": "notes"}, "targets": ["projects/plan", "budget"],
 "columns": [{"col": "field", "key": "status"}]}
```

`structuredContent.report` then has `"shape":"targets"` and one entry per
target in `results`, in order, all read from one snapshot. A list of one
answers in this shape too. Each entry carries its `target` and a `result`:

| `result` | Beside it |
|---|---|
| `record` | `document`, whose `path` is the note the target matched |
| `section`, `block` | `path`, the heading or block, and its `body` |
| `missing` | Nothing: no note matches |
| `ambiguous` | `head` with the first candidates and their total, and `hint` |

A `missing` or `ambiguous` target is also listed in
`structuredContent.unsatisfied`, and the call is not an error. A heading or
block the note lacks is listed there with its `target`, and its place holds the
note’s path alone. `collection`, `limit` and `after` page one document and are
refused with `targets`.
[Read several documents at once](cli.md#read-several-documents-at-once) states
the limits.

### Read named sections

`get` takes `sections`, a list of up to 20 headings to read in each note, with
`target` or `targets`:

```json
{"vault": {"by": "name", "name": "notes"}, "targets": ["projects/plan", "budget"],
 "columns": [{"col": "field", "key": "status"}], "sections": ["Risks", "Next steps"]}
```

Each record, in `report` or in a `results` entry, then carries `sections` with
one entry per name, in order:

| `result` | Beside `section`, the name you asked for |
|---|---|
| `section` | `heading` and `body` |
| `missing` | Nothing: no heading matches |
| `ambiguous` | `total`, how many headings match |

With an empty `columns`, `document` holds the path alone. A missing or ambiguous
heading is also listed in `structuredContent.unsatisfied`, and the call is not an
error. A target naming a heading or a block, or a `collection`, is refused beside
`sections`. [Read named sections](cli.md#read-named-sections) states how a name
matches.

### Read a whole file

`get` answers a structured record and can cut a long body. Call `cat` for one
whole document exactly as its file holds it:

```json
{"vault": {"by": "name", "name": "notes"}, "target": "projects/plan"}
```

`structuredContent.report` holds `path`, `text` and `content_hash`. Once the
JSON is decoded, `text` is the file byte for byte, line endings included, and
the hash is of exactly that text. The text block carries the same JSON, as for
every tool. The file is read when the call arrives, so it can be newer than
the index.

A file over 8 MiB, one that is not UTF-8 and one the vault excludes are
refused with `vault/source-refused` and a `reason`, never cut to fit. So is a
file Norn sees changing. Norn waits out a save in progress, but a save made in
place that pauses part-way can still be read part-written. `content_hash` is
of the text returned, so a write guarded by it is refused once the save
completes.
[Print a whole document](cli.md#print-a-whole-document) lists every reason.
Neither the host nor the `norn mcp` bridge bounds an answer below that: a file
at the limit made only of control characters, the costliest text to spell in
JSON, is about 104 MiB as a tool result. Your client may set a lower limit of
its own. Compare the text’s hash with `content_hash` if it could.

### Preview a move and approve it

For the [reading list example](../README.md#what-else-changes-when-i-move-an-article),
call `preview` with these arguments.

```json
{
  "action": "move",
  "arguments": {
    "vault": {"by": "name", "name": "notes"},
    "from": "articles/night-trains.md",
    "to": "archive/night-trains.md"
  }
}
```

`structuredContent.report.review` lists the move, each rewritten link with every
note that holds it, and any folder that the move makes or removes:

```json
{
  "approval": "a1_…",
  "changes": [
    {"change": "move_document",
     "moves": [{"from": "articles/night-trains.md", "to": "archive/night-trains.md"}]},
    {"change": "rewrite_link", "syntax": "markdown", "from": "articles/night-trains.md",
     "to": "archive/night-trains.md", "paths": ["reading.md"]},
    {"change": "rewrite_link", "syntax": "wikilink", "from": "articles/night-trains",
     "to": "archive/night-trains", "paths": ["reading.md"]}
  ],
  "folders_made": ["archive"]
}
```

Before asking for approval, report every entry of `warnings`, which is left out
when there is none. A warning about a link names its `address`, the notes that
hold it in `paths`, and its `outcome`:

| Outcome | What to tell the user |
| --- | --- |
| `skipped_*` | Norn will leave a link unchanged. Explain why it skipped the rewrite. |
| `made_ambiguous` | The link will match several documents. |
| `retargeted` | The link text stays the same. Its possible destinations may change, and the link may remain ambiguous. Verify the matches before reporting a specific change. |
| `left_broken` | The link will have no target after the change. |

A `links_unchecked` warning names files whose links could not be checked in full.
Tell the user that other warnings about them may be missing. If a wikilink that
Norn rewrites in a note's body also stands in its frontmatter, Norn can leave the
frontmatter link unchanged. The same address then appears in a change and in a
warning.

To make the change you reviewed, call `move` with the same arguments and the
approval:

```json
{
  "vault": {"by": "name", "name": "notes"},
  "from": "articles/night-trains.md",
  "to": "archive/night-trains.md",
  "approve": "a1_…"
}
```

The answer lists the files in `report.wrote`, and in `report.warnings` the
warnings that held when the change was written.

To finish an interrupted write, preview `apply` with `error.detail.plan` as its
`plan`. An `already_landed` warning lists the files that were already written. For
a file under `links_unchecked`, the original text is gone, so check the original
review for its other warnings.

### Groups and hints

Each tool names a group in `_meta["modgud/groups"]`, a one-element list. A gateway
that sits between a client and norn can use the group, or the hints below, to decide
which tools a caller may see.

| Group | Tools | `readOnlyHint` | `destructiveHint` |
|---|---|---|---|
| `read` | `help`, `find`, `search`, `get`, `cat`, `count`, `validate`, `describe`, `vault_list`, `vault_resolve`, `vault_status`, `audit`, `audit_archives`, `doctor_registry`, `preview` | true | not set |
| `write` | `new` | false | false (it only creates) |
| `write` | `apply`, `set`, `edit`, `move`, `delete`, `rewrite_wikilink`, `repair` | false | true |
| `admin` | `vault_register`, `vault_reload`, `init` | false | false |
| `admin` | `vault_unregister`, `vault_set`, `vault_migrate`, `vault_rebuild` | false | true |

Every tool sets `openWorldHint: false`. No tool sets `idempotentHint`. `preview`
is in the `read` group whatever its `action`, because it writes nothing. A client
can therefore allow every preview and still ask a person before each write.

### Calling a tool

For tools with a native verb, `arguments` are its parameters without `mode`, and
an absent `answer` means `short`. Each tool's `inputSchema` describes them. Where
a verb accepts one of several shapes, the schema lists all the properties and the
tool's description says which combination is required, for example "Give exactly
one of `path` or `where`." The host enforces the rule when it reads the call.

Select findings with `kinds` on `validate` and `repair`, or with a `has_finding`
predicate wherever a tool takes `predicates`, or `where` on `set`. Both take a
finding kind, a family or `link/missing-anchor`, which selects
`link/missing-heading` and `link/missing-block` together. A family is
`directory/*`, `document/*`, `field/*` or `link/*` and selects every kind under
that prefix, including kinds added in later versions. An automated `repair` of a
family can therefore start fixing more after an upgrade. Pass exact kinds, such
as `"kinds":["link/broken","link/missing-heading"]`, to pin it. For example,
`{"op":"has_finding","kind":"link/missing-anchor"}` keeps each document with
either finding once. Results name the kind itself, never the shorthand or a
family. See
[what each kind means](cli.md#validate-documents).

`validate` and `repair` also take `fields` and `targets`, optional lists beside
`kinds`. `"fields":["owner"]` selects the findings about that frontmatter field,
while the predicate `{"op":"missing","key":"owner"}` selects every finding of the
documents without it. `"targets":["old plan"]` selects the findings about links
written to that text, with any heading or block, even when no document has that
name. `"targets":["old plan#Goals"]` selects only that address. A finding matches
a list when it matches any of its values, and must match every filter given. An
unknown field is refused as `vault/unknown-field`, whose detail holds
`did_you_mean`, and text that names no link as `request/unreadable-target`. See
[how the text is compared](cli.md#select-findings-about-one-field-or-link).

The review of a `repair` counts the findings it skipped by reason, in
`review.repair.skipped`, and gives the `cursor` of the next batch, to pass as
`after`. To identify each skipped finding, preview with `"answer": "full"` and read
`report.plan.provenance.skipped`:

```json
{"finding":7,"reason":"no_declared_fix","path":"tasks/a.md","kind":"field/required-missing","field":"owner"}
```

`path` is where the note stood when the plan was made, even if the plan moves it.
For `directory/unreadable`, `path` is the folder.
`field` is present on every `field/*` finding, and `link` on every `link/*` finding
and on `field/wrong-target-type`. Pass `field` in `fields` or `link` in `targets` to
select that finding. Do not pass a link that holds `[[`, `]]` or `](`. One that is a
whole wikilink selects the links that wikilink names instead, as `[[gone]]` selects
the links to `gone`, and any other is refused. For those findings, use a path
predicate with `kinds`, such as
`"predicates":[{"op":"path","glob":"tasks/a.md"}],"kinds":["link/broken"]`. `tag` is present on every `document/undeclared-tag` finding and
names the tag without its `#`. A finding about the whole document has none of the
three. A plan saved by an older norn can lack all of these keys and still applies. An
older norn refuses a plan that has them.

A `field/wrong-target-type` finding stands on the note whose frontmatter field
links to a note of a type its schema rules do not allow. Its `target` is the
field, `value` the type found, or null where the note has none, and `head` the
linked note. Its `target_type` holds the `link` as written and the `allowed`
types: `types` lists them as far as the row's bound goes, and `total` counts
them all. See [how to write the rule](cli.md#check-the-type-of-the-note-a-field-links-to).

To confirm a preview of `vault_migrate` that returns `migrated`, pass
`report.review.approval` as `approve` to `vault_migrate`, with the same `vault`
you previewed. The approval covers that vault's registration. If the
registration or the migration has changed, the host refuses with
`vault/approval-refused`, and `error.detail.fresh` holds the migration it would
make now, with an approval of its own. If the reply is lost, send the same call
again: a migration that is made already answers `migrated` with a report whose
`outcome` is `already_applied`, and the vault is reloaded again. Omitting
`approve` asks for a new migration. Check `reload_refused` beside an applied report before assuming
activation.
An `already_current` answer needs no confirmation.

To confirm a preview of `init` that returns `scaffolded`, pass
`report.review.approval` as `approve` to `init`, with the same `vault` you
previewed. The approval covers that vault's registration and the starter's text,
so a changed registration, or a note that brings a new field, causes a refusal
with `vault/approval-refused`. So does a schema that stands by then, or a
registration that names a separate schema source: `error.detail.fresh` says
`nothing_to_change`. The exception is a repeat of the call that wrote the
starter, which answers `scaffolded` with a report whose `outcome` is
`already_applied`, and reloads the vault again. Without `approve`, `init` answers
those two as
`already_set_up` and `schema_elsewhere`. If the host cannot read a schema that
stands, it refuses the request.

`vault_rebuild` builds a vault's index again from its documents, and takes
`dry_run` as `vault_reload` does: `true` reports what the rebuild would do and
changes nothing. It is the recovery for a vault refused with
`vault/transition-withheld`, and needs no attach. In the moment the job that
withheld the vault is still ending, a dry run is answered, and a rebuild that
would otherwise run is refused with `host/entry-held`: it succeeds when sent
again once that job has ended. It keeps the vault's embeddings. Where it would
discard them, the report's `vectors` is `regenerated` and its `regeneration`
names the sidecar, the discard and an `approval`. Show the user what would be
discarded, and only with their approval call `vault_rebuild` again with that
`approval` as `approve_regeneration`. The approval binds the vault, its root,
the build and the discard: one that no longer matches is refused with
`vault/rebuild-refused` (`approval_stale`, class `conflict`), so preview
again. Without it the call is refused as `regeneration_unapproved`, naming
the same approval. `blocked` (class `operator`) names a file to repair, and
`regeneration_unavailable` a model that is not installed; Norn never
downloads one. A report with `started: true` says the rebuild began, not that
it finished: follow it with the verb `observe` names, `vault_status`.

`vault_resolve` refuses a directory at or under the recorded root of a
registration whose root is missing or cannot be reached with `vault/root-unavailable` (class
`operator`), naming the registration and root, rather than answering `none`.

To use a `vault_resolve` result, pass its registration's `name` in `vault`. For
`vault_set` and `vault_unregister`, pass the full `registration` object as
`name` to change only that registration. If the name now serves a different one,
the host refuses the call with `host/registration-changed`. Bare names still
select the current registration. [Name the vault](#name-the-vault) says how to
pin other calls.

A successful call returns the same JSON in `structuredContent` and in one
text block. A failed call returns `isError: true` and carries the error and
its class in `structuredContent` as `{"error": {...}, "class": "..."}`.
A JSON-RPC error answers only a malformed message, an unknown tool or
method, or bad protocol headers.

Tools declare no `outputSchema`.

## Limits you should know

- **No rate limit on tool calls.** Both revisions say a server must rate limit tool
  invocations. `/mcp` does not, and this is a declared nonconformance. `norn serve` is a
  local, single-user tool behind a bearer. The host does cap the work in flight: it
  answers `503` with `Retry-After: 1` when 64 requests are already running or it
  is draining for a stop.
- **An MCP client cannot verify the host first.** norn's own clients run a hello before
  they send a bearer. The hello proves that the process on the port holds the token, so a
  process squatting on the port cannot collect the bearer. An
  external MCP client cannot run the hello. It reads the token and sends the
  bearer, with no check on who answers. Running the host as a service narrows
  the window. While the service is stopped or restarting, another local
  user can bind the port first and collect a bearer from an external MCP client. A
  client that starts servers as commands can use [`norn mcp`](#bridge-a-stdio-client-with-norn-mcp),
  which runs the hello on every connection.
- **A started call is not cancelled.** If a client disconnects, a call that has not
  started is dropped. A call that has started runs to its end and its answer is
  discarded. `notifications/cancelled` is accepted and ignored.
- **Bodies are bounded.** A request body may be up to 256 MiB and must arrive within
  30 seconds.
