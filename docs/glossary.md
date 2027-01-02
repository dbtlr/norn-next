# Glossary

Canonical language for `norn`. Product language names concepts visible in the system's behavior; engineering language names project-specific concepts used to build and verify it.

## Product language

**Vault**:
A directory tree of Markdown files that Norn treats as durable source truth; other files may coexist without becoming vault documents.
_Avoid_: Collection

**Vault document**:
A Markdown file in a vault whose authored frontmatter and body are part of the source truth.
_Avoid_: Note, file (when the distinction matters)

**Vault file**:
A file in a vault that is not a vault document, whose name carries an extension and none of whose path segments leads with a dot, known to Norn by its path and name alone, never by its content.
_Avoid_: Attachment (which names the vault attachment lifecycle), asset

**Dot-led path**:
A path one of whose segments begins with a dot. It names nothing in the vault: Norn neither reads nor writes beneath it, as Obsidian ignores it, except for the vault's own control files.
_Avoid_: Hidden file, dotfile (which name only the last segment)

**Vault schema**:
A user-authored declaration of the valid structure and values of vault documents: field types and shapes, the tag facet, schema rules, path rules, creation rules and the inbox.
_Avoid_: Doctrine, schema (unqualified)

**Schema content model**:
The typed reading of a vault schema's bytes — the declared fields with their types and shapes, the schema rules, the declared tag facet, the path rules, the creation rules, and the inbox. It is a pure function of those bytes, so its identity is the schema fingerprint, and it is what derivation and the read surface act on rather than the bytes themselves.
_Avoid_: Parsed schema

**Schema exclusion**:
A place a vault schema declares outside the vault: a Markdown file or other file there, or beneath a folder there, is not in the vault, so Norn neither reads, indexes, resolves nor writes it, and refuses to create or move anything into it. It is broader than an ambiguity-ignore path rule, which keeps a document in the vault and out of the candidates a short link counts, and than a schema rule's exclusion, which takes a document out of what that one rule selects.
_Avoid_: Ignore (unqualified), hidden path

**Validation exemption**:
A place a vault schema keeps in the vault without judging what stands there: a vault document there, or beneath a folder there, stays indexed, searchable and a link target, while the schema and link-health findings it would originate are not reported; what its bytes fail to say still is. A schema exclusion of the same place wins, and a schema rule's exclusion differs in sparing a document only that one rule.
_Avoid_: Ignore (unqualified), skip, template folder

**Observed folder**:
A vault folder that directly holds at least one vault document the vault includes, reported as it stands: the vault root is `.`, a folder holding notes only beneath it, only vault files or nothing is none, and a validation-exempt folder is one. It says where documents are, not where a schema rule lets them be, so it follows no schema rule, document type or declared placement and carries no judgment of its own.
_Avoid_: Declared folder, allowed folder, directory (when the schema's placement is meant)

**Schema rule**:
A named part of a vault schema stating what the vault documents it selects must hold. It selects by what a document's frontmatter says, and a path narrows that selection or, alone, adds an area's requirements; a document is held to every schema rule that selects it at once, and where it stands never decides what it is.
_Avoid_: Rule (unqualified; a creation rule is a different concept), folder rule, validation rule

**Creation rule**:
A named rule in a vault schema for making a new vault document: where it is written, the values a caller must supply, and the frontmatter and body it starts with. Every value it varies on is fixed when the change that makes the document is planned.
_Avoid_: Template (a creation rule is written in templates, and is not one), creatable

**Inbox**:
The one place a vault schema names for capturing a new vault document that no creation rule describes; each capture there is numbered.
_Avoid_: Capture folder

**Derived state**:
Rebuildable state computed from vault documents. It is never the source of truth.

**Audit history**:
The durable account of the changes Norn made through one vault registration, kept apart from derived state because nothing can rebuild it. It is live while a vault registration names it and archived otherwise, and it answers for Norn's own writes alone.
_Avoid_: Log (unqualified), journal, change feed

**Change record**:
One entry of an audit history: what one request set out to change, saved before any file is written, and what came of it. An outcome Norn cannot establish stays recorded as unknown.
_Avoid_: Operation (which is one requested change within a plan), transaction, event

**Trust state**:
The explicit assessment of whether a vault entry's derived state may safely answer requests.

**Rolling heal**:
A background pass that re-verifies an attached vault against its derived state and repairs changes the watcher did not report.
_Avoid_: Drift scan

**Watcher miss**:
A vault change a rolling heal repairs after the watcher has had time to report it.
_Avoid_: Fidelity defect

**Vault registration**:
Inclusion of a vault in the host's durable serving set. A vault included in that set is a registered vault.

**Plan**:
A declarative proposed vault mutation, including its intended effects and the conditions under which they remain safe.

**Operation**:
One requested change a plan is authored in: a kind, its fields, and optionally the conditions its author observed.
_Avoid_: Step, op

**Transition**:
One file's resolved change within a plan: the state the file must hold before the write and the state it holds after, each either absent or a content hash.

**Resolved plan**:
A plan whose operations have been resolved into transitions, together with the conditions its resolution depended on. It is what a full preview returns and what an apply can re-send.

**Condition**:
A fact a plan depends on, recorded with the plan and checked before any target is published. An author condition is one the operation's author observed, and on a file the plan writes it becomes that target's before-state; a plan condition is one the planning read: what a file the plan does not write holds, what one link resolves to before the plan and after it, what one address resolves to once the plan has been applied, or which vault documents a match set holds.
_Avoid_: Precondition, fingerprint

**Match set**:
The vault documents that some field values or one filename stem match in the vault as it stands before a plan writes. A condition names the match set its author expects, empty included, so a document that starts, stops or moves out of matching refuses the plan even when every file the plan names is unchanged. A document whose fields are unknown leaves every match set selected by field values unknown, and a folder that cannot be listed leaves every match set unknown. Either refuses the plan too, unless it has a validation exemption.
_Avoid_: Owner set, uniqueness rule

**Confidence level**:
How a change a repair proposes was reached: declared, when the vault schema's author wrote the fix; derived, when its answer is provably the only one; or suggested, when it is a deterministic heuristic's single best answer, without proof. A repair admits proposed changes down to a chosen level and skips the rest.
_Avoid_: Certainty, score (a suggestion's score is its evidence, not its level), high or medium

**Root identity**:
The identity of the directory a vault is rooted at, independent of the address that names it. A resolved plan carries it, so the plan applies only to the vault it was planned over.
_Avoid_: Vault root (for the identity rather than the path)

**Landed target**:
A target of a plan that holds its after-state, whichever writer put it there; a removal is landed when its path is absent.

**Drifted target**:
A target of a resolved plan that holds neither its before-state nor its after-state, so the plan no longer describes it.
_Avoid_: Stale document, drift (which names where authored control files stand against the served ones)

**Forecast**:
A report of what a plan would do against a particular observed vault state.

**Review**:
The short answer to a preview: every change and every warning of one plan, with the note text the caller sent left out, and each field value and what Norn worked out shown.
_Avoid_: Summary, diff

**Approval**:
A short value, new for each preview, that stands for the plan and the warnings that preview reviewed. A write that carries it goes ahead only if planning the request again gives that same plan. It is neither a permission nor a secret. The approvals of a purge, of a new audit history and of discarding embeddings are separate things.
_Avoid_: Token (a client's credential), fingerprint, confirmation

**Interrupted apply**:
An apply attempt that published part of the requested mutation before stopping short of the whole plan. Confirming a target another writer completed is not publication by this attempt.

**Refusal**:
A resolved outcome in which Norn performs no requested mutation or answers no requested read because safety, trust, or preconditions are not satisfied.
_Avoid_: Error, failure (when the distinction matters)

**Finding**:
A structured statement that vault state violates its vault schema or cannot be resolved unambiguously. A **place-scoped** finding states that no document is derived at the place it names, so a readable document standing there withholds it; a **document-scoped** finding states something about the document derived at that place and stands beside it.

**Repair advisory**:
A statement a repair makes about the vault schema rather than about one document — a field holding values of mixed types, a schema rule selecting no document — carrying its evidence and the schema text that would answer it, never a change. It is computed when a repair runs and never stored.
_Avoid_: Advisory (unqualified, where a repair's is meant; an attach advisory, a forecast's link advisory and a count's mixed-offset advisory are other in-band notices), warning (a finding severity), hint

**Quarantined document**:
A vault document Norn cannot decode, which therefore contributes no derived state and is named by a finding carrying its path and the cause, except while a readable document occupies the same rendered place. Quarantine is scoped to the one document; the rest of the vault is derived and served.
_Avoid_: Skipped, ignored (when the distinction matters)

**Resolution target**:
A document reference interpreted through one resolution grammar across every Norn surface.
_Avoid_: Path, stem (when referring to the complete reference)

**Resolution candidate**:
A vault document or vault file that could satisfy a resolution target.
_Avoid_: Candidate (unqualified)

**Ambiguity class**:
The set of vault documents and vault files satisfying the same resolution target when that target does not identify exactly one candidate.

**Link health**:
Whether a link names exactly one vault document or vault file, and, for a document, whether it holds the named heading or block. A link is broken when it names none, ambiguous when it names several, and has a **missing anchor** when its document lacks the named place, reported as a missing heading or a missing block by which of the two the link is written to name; each failure is a finding about that link. A link naming one candidate through `vault://`, a scheme Obsidian cannot open, also carries a finding unless its missing anchor takes precedence. A link addressed outside the vault is not judged; anchors on vault files and anchors on broken documents are not judged, because a broken document's headings and blocks are unknown. A path-addressed link resolving to nothing beneath a directory marked unreadable is not judged, because its target is unknown. A suffix-addressed link stays judged over the names held. What `type` the linked document has is a target type's question, not the link's health, and one link can have a finding for each.

**Target type**:
The `type` a schema rule allows a vault document to have when a frontmatter field's wikilink reaches it. Three things are told apart: a link-shaped field is one the vault schema declares to hold links, a resolved link is one whose link health names exactly one document, and the target type is what that document must then be. Only the first is about the field's own value. A document of another type, or of none, raises a finding on the document holding the link, which follows the linked document when it changes.
_Avoid_: Link type, reference type, field type (which is the declared type of a field's value)

**Answer reading**:
The current request's trust state and store generation, carried on the report so a consumer judges the answer without a second request. A retained count report separately names the original source state in `counted_at`; its rows remain fixed while the answer reading describes current acquisition and trust. Every search answer also declares the search ladder it ran, the lexical floor alone included, so no consumer infers a ladder from an absence: each rung that ran, each model and, for a model that holds derived state, how far that state trailed the store; a model applied at request time holds none and reports no lag.
_Avoid_: Reading (unqualified; a walk refusal that stands is also a reading)

**Search ladder**:
The ordered rungs a ranked search may answer from: a model-free lexical floor, then model-backed rungs a vault enables. The lexical floor and vectors are retrieval rungs, which find candidates of their own; expansion and re-ranking act on retrieval, expanding the query for or re-ordering what a retrieval rung found. Every ladder holds at least one retrieval rung. A request may run fewer rungs than the vault enables.

**Field universe**:
The exact set of field names a vault can be asked about: the keys its vault schema names, in a field declaration or a validation rule, united with the keys its documents actually carry.

**Missing**:
What a document's field is when the document omits it or holds null at it, which a required field rule reports and the missing filter and count group select.
_Avoid_: Absent (a document read tells an absent field from a null one), empty

**No usable value**:
What a document's field has when the document holds it, not as null, with nothing in it to group or order by: an empty list, a map, or no value that reads as the field's declared number, boolean or date. The field is not missing. A sort places both kinds of document together, apart from the documents with a value.
_Avoid_: Missing, invalid

**Vault request**:
A request addressed to one vault and answered by the host from that vault's entry. Every read and reload is a vault request, and so is a status reading that names a vault.

**Registry request**:
A request addressed to the host's serving set as a whole: registering, unregistering, listing, resolving, or editing registrations, and the status roll-up over every vault.

**Installation request**:
A request that acts on the norn installation itself: it names no vault, carries no answer reading, and is the only kind of request permitted to reach the external network beyond the loopback every routed request crosses.
_Avoid_: Local command, offline verb

**Managed copy**:
An installed `norn` executable that a receipt names: the file at the receipt's exact path, with the receipt's owner and digest. A copied, moved or changed executable is an unmanaged copy, which can be replaced only with explicit consent and never by itself.
_Avoid_: Managed install, tracked binary

**Installation receipt**:
The record of one managed copy: owner, exact path, target, release and installed digest, kept by the installer apart from the host's files. It grants nothing to any vault.

**Update preference**:
The release class a managed copy updates to, kept with its receipt: stable, the default, or nightly. A nightly preference also takes a stable release newer than every nightly. Leaving nightly for stable is a downgrade that needs its own confirmation.
_Avoid_: Channel (the build's live or development identity), release track

## Engineering language

**Channel**:
The installation a build belongs to, released or development, which keeps each installation's machine-local state, port and host apart on one machine.
_Avoid_: Environment, profile

**Explicit host**:
A host process a person or a service manager started. It runs until it is stopped, and no other start displaces it.
_Avoid_: Daemon, server (unqualified)

**Auto-launched host**:
A host process a client started because no host answered. It stops after an idle timeout, and an explicit start may take its place.
_Avoid_: Background host, temporary host

**Takeover**:
An explicit start replacing its channel's auto-launched host: it asks that host to drain and takes the channel once the host has gone.
_Avoid_: Restart, handoff

**Hello**:
The exchange in which a client proves that a listener is its own channel's host, holding the same token, before it sends that token on the connection.
_Avoid_: Handshake, ping

**Store schema**:
The internal structure and version of Norn's rebuildable derived state.
_Avoid_: Schema (unqualified), vault schema

**Changeset**:
A group of document derivations and deaths submitted together for one atomic application.
_Avoid_: Batch, diff

**From-zero build**:
The construction of a canonical store from empty: a vault's first build, and every rebuild of a store from zero. One construction path serves them all, and a store is under construction until that build ends.
_Avoid_: Initial index, full reindex

**Vault entry**:
The host's runtime state for one attached vault, including the resources and trust state used to serve it.

**Vault attachment**:
The lifecycle that associates a vault with a vault entry and establishes trustworthy derived state before requests are served.
_Avoid_: Attach (as a noun)

**Enforcement posture**:
How a boundary invariant is currently carried: by a withheld dependency edge, an executable lint, or an explicit review judgment. A planned rule is not enforcement until it exists.

**Review-held invariant**:
An invariant carried by an explicit human judgment because no executable rule currently expresses it.

**Dormant carrier**:
An unreached implementation path retained because the layer roadmap names its future consumer. A path with no named consumer is speculative, not dormant.
_Avoid_: Dead code, speculative seam

**Maintainer**:
The single process maintaining one registered vault’s derived state and serving requests against it. Maintainership is exclusive over that derived state — one vault reached by two registrations has two of them, each maintaining its own — and it never restricts any process’s access to the vault’s files.
_Avoid_: Owner, single-owner

**Shadow**:
A staged, unpublished copy of one document write. A shadow is never a vault document and is never surfaced by any Norn reading surface; publication is atomic, and a shadow that outlives its write attempt is inert.
_Avoid_: Temp file (when the distinction matters)

**Post-state identity**:
The identity a landed write reports for what it published, by which Norn later recognizes its own writes.

**Own-write ledger**:
The record of post-state identities Norn’s writes produced, consulted to distinguish its own filesystem events from foreign ones.

**Size-independence pair**:
The same operation run at two fixture scales with structural counters compared by name, demonstrating that cost does not grow with vault size.

**Authored threshold**:
A checked-in range, ceiling, or baseline changed only by a reviewed edit with stated grounds. Observations may justify changing it but never redefine it automatically.

**Pillar**:
One named body of derived state the store maintains and heals as a unit.

**Index projection**:
A declared unit of derived state naming its inputs, whether it is deterministic, and the one key that invalidates it wholesale. The declaration decides its derivation lane.

**Derivation lane**:
One of two maintenance disciplines for derived state. Lane 1 is deterministic projection of vault documents, committed inside the changeset. Lane 2 is everything else: asynchronous, eventually consistent, and derived from lane-1 records rather than vault files.
_Avoid_: Sync/async indexing (unqualified)

**Background lane**:
The host's capacity for background work that needs no vault claim, kept apart from the capacity that serves writes, readiness and claim-bound maintenance so that it never takes theirs. It is not a derivation lane: it carries work of both lanes.
_Avoid_: Worker, maintenance worker, lane 3

**Engine**:
A lane-2 domain that owns a sidecar database, consumes the change feed, and answers its own query capabilities. An engine never reads vault files.
_Avoid_: Worker, plugin

**Sidecar database**:
A derived database owned by one engine, rebuildable independently of the main derived store.

**Change feed**:
The ordered, resumable view of lane-1 change that a consumer reads at its own pace. It is answered from current state, never kept as a log.
_Avoid_: Event queue, event bus

**Store epoch**:
The identity a derived database carries from creation to discard. Progress recorded against one epoch is not valid in the next.

**Store lifetime**:
The span during which one derived database stands for a vault, from the attach or rebuild that opens it to the detach, discard or replacement that ends it. Work bound to a store lifetime ends with it. A store epoch can outlast a store lifetime: a detach ends the lifetime, and a later attach opens another over the same database and epoch.

**Cursor envelope**:
A typed continuation position — where a page stopped, and what it was read against — rendered as one opaque string on the wire. A retained count continuation also names a result with a bounded lifetime; expiry requires restarting the count. A client holds the string unchanged and never decodes or branches on what it carries.
_Avoid_: Cursor (unqualified) — elsewhere in this glossary "cursor" names a change-feed position, a different concept from the wire continuation

**Watermark**:
How far an engine has drained one feed: how many writes the store had committed when the engine last read that feed to its end, qualified by the store epoch that count was taken in. Freshness is how many committed writes a reader's view of the store holds past the watermark.
_Avoid_: Cursor (a cursor is a feed position, not a store generation)

**Death**:
The record a document's removal leaves in the derived store: the removed path, the hash of the content it last held, how the removal was learned, and where in the store's write order it was learned. A death stands only while its path holds no document, and only while lane 2 has not read it, up to one unread death per live document, or while a broken link would read it. A tombstone is the same record, named as the store keeps it.
_Avoid_: Deletion record

**Death prune**:
The claim-bound maintenance work that removes the deaths no reader needs any longer and raises the death floor.
_Avoid_: Prune (unqualified) — a heal's prune removes the documents a walk no longer finds and records their deaths

**Death floor**:
The highest point in the store's write order at which the death prune has removed a death. A change-feed consumer that has not read through it cannot resume where it stopped, and reconciles against current state instead.
_Avoid_: Watermark (a watermark says how far a consumer has read; the floor says how far the store has forgotten)

**Read-through generation**:
The point in the store's write order at or below which lane 2 has read every death in the change feed, or accounted for it by a reconcile. The death prune keeps the deaths past it, up to a bound the vault's size sets.
_Avoid_: Position, cursor (a cursor is where a consumer resumes; this is what it has read), watermark

**Sidecar revision**:
Which sidecar state an answer came from: a count of committed sidecar mutations, qualified by the sidecar's own epoch. It identifies state; it says nothing about freshness.

**Progressive revalidation**:
Converging derived state after a contract change by re-deriving only what the change invalidates rather than rebuilding the whole.

**Inference firewall**:
The rule that inferred or higher-order derived state answers queries only, and never becomes a finding, a plan, or a repair input. State derived from lane-1 pillars is not higher-order.
