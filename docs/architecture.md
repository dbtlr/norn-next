# How Norn works

Norn lets many writers share a folder of Markdown files. One host per
channel serves registered vaults. A host maintains a local index so a
question can be answered without opening every file. It has exclusive
responsibility for its own store. It can never assume exclusive access
to the folder. The [product principles](principles.md) explain what these
boundaries protect.

## What would we lose?

For each piece of state, ask **what can reconstruct it, what that costs,
and which decisions may depend on it**. Storage location alone answers
none of these questions.

| State | How to treat it |
|---|---|
| Authored documents, vault schema and configuration | These are the inputs. Protect the original files and the author’s formatting. Rebuilding an index gives no permission to rewrite them. |
| Machine settings, registrations and credentials | The Markdown tree cannot tell us which vaults to serve, which external schema to read or who has access. Keep these decisions separate from rebuildable data. |
| Current names, headings, fields, links, findings and full-text index | A fresh build over the same readable files and rules is the reference for incremental updates. A parser change can make old rows wrong even when the files are unchanged. |
| Version-change records | Which build last opened each vault, and what a prepared version change approved or left owing. No database can say whether the build that wrote it has judged it since, so keep these beside the registrations, outside every rebuildable database, where a rebuild cannot erase an obligation. |
| Audit history | Nothing can reconstruct what Norn changed and when. Keep each vault's history in its own durable database, outside the directory of rebuildable state, and never discard, replace or repair it without an explicit approval. No finding, plan or link depends on it. A write waits for its record. See [audit history](audit.md). |
| Semantic embeddings | Keep costly vectors in an independent database. After rebuilding the main index, reuse a compatible vector when its path, body, model and model version still match. Editing only frontmatter leaves the body unchanged. |
| Evidence of past changes | Today’s files cannot always tell us where a deleted file went. Retained evidence can help repair follow a move. A rebuild can lose that suggestion. A repair must still justify its proposed change against the present vault. |
| Retained counts | A caller can page through one fixed result while the vault changes. If it expires, the caller starts again. Silently continuing from newer data could skip or duplicate answers. |

### The installation check

Run the candidate binary’s `norn serve --check` before switching versions.
It uses its own readers without activating or modifying the installation.
Its database reads create and delete no file, even when a host stops
beside the check.
Rebuilding the main index loses no authored work. Discarding an enabled
engine’s existing embeddings calls for a decision. If the risk cannot be
assessed because a database is unreadable, the check blocks the switch. An
archived audit history is the exception: it is reported, since no vault uses it.
See [compatibility before a version change](cli.md#check-compatibility-before-a-version-change).

The check is a snapshot, and the files can change before the new build
starts. So the first build to open a vault after a version change judges
it again, with its own readers, before it opens the index or the semantic
database. The audit history never withholds a vault, only its writes. A lossless
change proceeds with a notice. A discard proceeds only on an approval tied
to that vault, its root and the build it was prepared for. Anything else
is withheld with its cause, and the other vaults keep serving. Record an
obligation before switching, and clear it only after a safe open. An
approval prepared for the next build is never used up by the build still
serving. See [the first use after a version change](cli.md#the-first-use-after-a-version-change).

An installer follows the same order. It believes a downloaded release
only after its signature, manifest and archive bytes verify. Then the
release's own executable runs the check and the host-owned preparation
before it replaces a copy. A receipt records which copy the installer put
where, and the release class that copy updates to. It grants nothing to a
vault. The host's installation check reads it only to classify its format,
and no serving decision reads it. An update replaces only the copy its
receipt manages, through the installer's own procedure. It learns which
releases exist from an unsigned listing, and it believes a release only after
that release's own signed manifest authenticates. See
[installing Norn](install.md).

The check also reads the user service's definition, which runs a host at
login. A definition written by a newer build is reported, and this build's
service commands leave it as it stands. See
[running the host as a user service](cli.md#run-the-host-as-a-user-service).

## How a change travels

### A notification tells us where to look

Editors and sync tools can split one edit into many events or combine several
edits. Recheck the affected paths. A timestamp can help schedule work, but
only a content hash can establish that the bytes stayed the same. If
observation was interrupted, widen the check until trust is restored.
An unreadable folder supplies no evidence of deletion.

### Limit the effect of a failure to what depends on it

An unreadable document can still be known by name. Withdraw its old
content and explain the gap. An unreadable schema on first opening a
vault affects every document, so report the cause and withhold answers.
Treating the missing knowledge as an empty set of rules would make a
broken vault look valid. A failed optional search engine affects only
the answers that need it.

### Publish related facts together

A heading rename can break a link in a document that nobody touched.
Update the heading and affected findings together so a reader cannot see
one without the other. For each new stored fact, identify what could change
its answer and how to find the affected records. An embedding can catch up
later because no decision about the validity of the vault depends on it.
Report its own freshness.

### Read a snapshot. Check a write against the files.

A section read uses the headings and body from the same snapshot, under
the schema that produced it. Mixing yesterday’s offsets with today’s file
could return the wrong section. Account for changes already observed when
a read arrives, then answer as soon as its inputs are trustworthy. Waiting
for the entire vault to go quiet could starve every reader.

One read answers from the file: a request for a document’s exact source.
The index names the document, since only a document of the vault may be
read, and the text and its hash then come from the disk together. Nothing
rebuilds a source from indexed parts, because the parts no longer hold the
author’s formatting. The answer can be newer than the snapshot that named it,
so it says which bytes it is. A file seen changing is refused, and a save in
progress is waited out for a short, bounded time. An in-place save that
pauses part-way for longer can still be read part-written. The hash is of the
text returned, so a write guarded by it is refused once the save completes.

A bulk edit can select documents from the index. Before publishing it,
check the actual targets and the assumptions the plan depends on. A new
backlink can change the safety of a deletion even when the target’s bytes
are identical. Preview and apply use the same judgment.

A plan can also require the exact set of notes that match some values or a
name. No hash of a named file can show that another note joined the set, so
the index answers. If the set is not known, refuse. A note whose fields are
unknown might hold the values, so it leaves every match on fields unknown. A
folder that cannot be listed might hold any note, so it leaves every match
unknown. The exception is a place the schema exempts from validation, which can
therefore hide a match.

The index can be a moment behind the files. So a write that requires such a set
waits, before it is planned, until Norn has received the changes that were made
before the write arrived. A note saved and closed before the write was sent is
then always counted. To know how far it has received, Norn makes a change of its
own: an empty hidden file in the vault’s root. A native watcher reports changes in
the order they were made, so the file’s report follows theirs. A vault watched by
polling has no such order, so there the wait lasts until a scan that began after
the write arrived has ended. Norn removes the file as soon as the wait no longer
needs it: almost at once with a native watcher, and after a scan has seen it in a
polled vault.

The wait ends after five seconds at most. If Norn has not caught up by then, or
the root takes no new file, the set is not known: the write is refused, says why
and changes nothing. In a polled vault so large that a few scans take longer than
that, such a write can be refused every time. A replaced root or a lost watcher
is no unknown set. It ends the wait with the refusal that it gives any write.

While one write waits, reads continue as at any other time and account for the
changes Norn had taken in when they arrived. Other writes to the vault can queue
behind it. A preview, and a write that requires no set, make no hidden file and
have no such wait of their own.

The hidden file is no part of the vault. It raises no finding, counts as no
change and enters no audit record. A crash can leave one behind. Norn removes it
later, and only where its name and its emptiness show that Norn made it. Another
program that lists the root can see the file while it is there.

The promise has two limits. No lock covers the folder, so it ends with the notes
saved before the write was sent. Norn looks for new changes once more just before
its first write, which catches most later saves, but a file saved after that look
can still slip through, as can one saved just before it and not yet received. And
Norn counts only what the operating system reports. A native watcher does not hear
of a note that another machine saves to a shared folder, and a polled one sees it
once it appears on this machine. Say so wherever the guard is offered.

An approved write is planned twice: once for the review, and once when the
approval comes back. The host stores no plan in between. A stored plan would be
state that a restart loses and that every later check would have to distrust. The
[approval](approvals.md) is a digest of the reviewed plan and its warnings, and
the second plan must match it before anything is staged or written. The audit history can then
explain a mismatch, for example that an earlier call already made the change. It
never permits a write, so a lost or damaged history costs an explanation and
never the safety of a file.

Stage the entire plan before publishing any target. Individual files can be
replaced atomically. A multi-file edit can stop partway through. Preserve
the distinction between a refusal, an interruption and an unknown outcome
so the caller can recover without overwriting a later edit.

### Check identity where it matters

A link, a filesystem path and a write target ask different questions.
Obsidian’s rules determine what a link means. The filesystem determines
which names refer to the same entry. A plan checks the identity of the
root it was made against, since a different directory can take over the
same path. A similar distinction applies to the host. A local address
locates a listener. Norn’s own clients verify who answered before sending
a credential. External HTTP MCP clients lack that check.

### Make routine work follow what changed

Let SQLite filter, aggregate and page the indexed facts. Keep memory
proportional to the working set. A typo fix in a popular document should
not revisit thousands of incoming links. A heading rename should reach
the links that name the changed heading. Check both the answer and the
amount of work. A fast machine can hide an unnecessary scan. The
[performance guide](performance.md#workloads) describes the workloads.

Keep expensive, independent work off the path of an edit. When a background
result arrives, check that it still belongs to the active data and
configuration. A slow result from a retired model must never overwrite a
newer one.

## Where code belongs

A crate earns its boundary by isolating an effect, enforcing a rule,
containing a heavy dependency or supporting independent use. A module
usually suffices for the rest. Give new code only the access its job needs.

For example, `norn-text` can recognize a link without knowing which
documents exist. The store can resolve that link without parsing Markdown.
The host brings those two abilities together. Adding a link syntax should
never require a second parser in the database.

### The crates

| Crate | Owns | Earned by |
|---|---|---|
| `norn` (bin) | Assembles the client and server in one executable. | Keeps the two sides independent. |
| `norn-client` | Command grammar, selection, confirmation, dispatch, the local installer and updater and the control of the user service through the platform's service manager. | A local command can act as a genuine host client. |
| `norn-console` | Terminal rendering, the primitives that human output is composed from, prompts and diagnostics. | Reusable presentation without vault knowledge. |
| `norn-serve` | Process lifetime, connections, authentication and HTTP routing. | Isolates network and process effects. |
| `norn-mcp` | Translates between MCP and typed Norn operations. | Protocol changes stay outside vault logic. |
| `norn-wire` | Shared requests, plans, reports, failure types and their grammar. | Both sides can agree without doing I/O. |
| `norn-host` | Coordinates registrations, trust, reads, planning, application and background work. | One owner can order competing work on a vault. |
| `norn-fs` | Observes vault files, watches paths and publishes checked file changes. | Filesystem races and durability have one owner. |
| `norn-text` | Reads and edits Markdown and frontmatter. | The same syntax governs extraction and rewriting. |
| `norn-config` | Parses configuration and schemas and stores machine-local settings, registrations, credentials, installation receipts with each copy's update preference, and the user service's definition. | Configuration meaning stays independent of vault I/O. |
| `norn-db` | Opens SQLite connections and handles database mechanics and damage. It rebuilds a derived database and refuses to rebuild a durable one. | Databases share one implementation of storage safety. |
| `norn-store` | Defines the main projection, writes related facts together and answers indexed queries. Defines the audit history, in a separate database that shares no table or transaction with the projection. | Queries and the schema they rely on evolve together. |
| `norn-semantic` | Maintains and queries the separate vector index. | Costly results have their own lifetime and freshness. |
| `norn-embed` | Converts text to vectors under an identified model. | Isolates the model runtime from vault and storage access. |
| `norn-trust` | Verifies signed release manifests against trusted roots. | Package authenticity can be established independently. |
| `norn-fixtures` (dev) | Builds repeatable vaults for tests and measurements. | Independent inputs for many test suites. |
| `norn-testkit` (dev) | Shares test support, measurements and architecture checks. | Evidence stays outside the shipped product. |
| `norn-workspace-hack` (dev) | Unifies dependency features for development builds. | Build optimization stays out of production behavior. |

### Boundary invariants

1. **Route vault requests through the host.** The client can ask for confirmation and dispatch `init`. Only the host can arrange the resulting vault writes.
2. **Separate coordination, data and database mechanics.** The host directs changes, the store owns their SQL meaning, and only `norn-db` opens SQLite connections.
3. **Keep the wire contract pure.** Exchange typed requests and results. Their construction needs no workspace dependency or external effect.
4. **Use one plan vocabulary and one applier.** A repair must meet the same checks as a direct edit.
5. **Give each operation one meaning.** Flags and tool schemas can present it differently. Parameters that change its meaning belong in the shared vocabulary.
6. **Render through the console.** A verb returns data. One place handles output, color and terminal behavior.
7. **Keep the console independent.** The client translates Norn concepts into presentation. The console imports no Norn crate.
8. **Limit vault access.** File effects pass through `norn-fs`. Main-index and audit-history access passes through `norn-store`. The semantic engine owns only its separate database.
9. **Keep the watcher factual.** It reports possible filesystem changes. The host decides what those changes mean.
10. **Use one document grammar.** A query, a repair and a rewrite must recognize the same passage through `norn-text`.
11. **Separate registry storage from registration policy.** `norn-config` owns machine settings, credentials, registry storage and the version-change records. Only the host uses its registry and version-change APIs to decide which vaults are served and opened.
12. **Give inference read-only access to committed facts.** The semantic engine reads the store’s change feed and writes its own index. Its predictions cannot determine findings or plans. The embedder sees only text and model inputs.
13. **Keep protocols outside the host.** The host can explain a refusal without knowing whether the caller speaks HTTP or MCP.

### Dependency allowlist

The [architecture gate](../crates/norn-testkit/tests/architecture.rs)
checks this table against Cargo’s direct **normal dependencies** between
workspace crates. Development dependencies are outside the table. Build
dependencies between members are forbidden. Third-party crates are outside
the table too; the comment above a crate's entry in the depending member's
`Cargo.toml` says why that member needs it.

Review still decides whether a crate uses its access for the intended
purpose. The host directs changes to the main store. The semantic engine
can only read its feed.

Written out, the permitted edges are exactly:

| From | To |
|---|---|
| `norn` (bin) | `norn-serve`, `norn-client` |
| `norn-serve` | `norn-mcp`, `norn-host`, `norn-wire`, `norn-config` |
| `norn-mcp` | `norn-wire` |
| `norn-host` | `norn-store`, `norn-wire`, `norn-text`, `norn-fs`, `norn-embed`, `norn-config`, `norn-semantic` |
| `norn-client` | `norn-wire`, `norn-console`, `norn-config`, `norn-trust` |
| `norn-store` | `norn-wire`, `norn-db` |
| `norn-semantic` | `norn-db`, `norn-store`, `norn-embed` |
| `norn-config` | `norn-wire`, `norn-text` |
| `norn-testkit` (dev) | `norn-fixtures`, `norn-wire`, `norn-store` |
| `norn-wire`, `norn-text`, `norn-fs`, `norn-embed`, `norn-console`, `norn-db`, `norn-fixtures`, `norn-workspace-hack`, `norn-trust` | *(none)* |
