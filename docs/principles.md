# What Norn protects

Norn helps people and agents keep a shared Markdown vault consistent under
rules its authors write. When saving an agent a step would put someone’s
work or the accuracy of an answer at risk, take the extra step.

## The vault belongs to its writers

Edits from an editor or a sync service are legitimate even when Norn
misses them. The files and the author’s rules are authoritative. People
must be able to discard Norn’s index and keep their work.

## A misplaced article is still an article

Frontmatter says what a document is. A folder can add requirements.
Moving an article into a folder of meeting notes should let Norn flag a
filing mistake. Silently reclassifying it would hide the mistake. When
rules conflict, show the conflict.

The exception is a place the vault schema explicitly exempts from
validation, such as a folder of templates. The author declares that its
documents are not judged, so they raise no findings there. A document
moved out of it is judged where it lands.

## Documents must work in Obsidian

A document Norn considers correct must open and look right in Obsidian.
Tags in the body and frontmatter should have the same meaning in both
tools. Norn’s edits must preserve that compatibility and respect the
author’s formatting.

Wikilinks and Markdown links should lead to the same targets. A link
Obsidian opens should never be reported broken. The exception to both
rules is an explicit exclusion in the vault schema. Obsidian does not
know about those exclusions, so a short link can resolve differently
or lose its only candidate in Norn.

Norn can be stricter about correctness. When several targets remain,
report the ambiguity even if Obsidian opens one of them. Guessing which
one to rewrite risks redirecting a later edit.

## Protect query speed

People and agents ask the same questions throughout an editing session.
Adding a feature should leave existing queries just as fast. A request
for one section should stay cheap as the vault grows. Check the answer,
measure the work and investigate avoidable slowdowns, especially on a
vault that is already open.

## Say what is known

Losing permission to read a file proves neither that it vanished nor that
its contents stayed the same. Preserve what is known, mark what is unknown
and keep unaffected work available. Account for changes already observed
without waiting for everyone to stop editing.

## Use models only for discovery

Search must work without a model. An opt-in, pinned local model may rank
results. Its output never determines findings, link resolution, plans,
repairs or refusals. A similar filename is still a guess, even if the
same name wins every time. Include suggested repairs only when the caller
asks for them.

## Make partial progress safe

Let someone fix one bad list item while another waits. Prevent new schema
violations by default and report any the caller explicitly allows. Use
the same plan and safety checks across interfaces. If the approved plan
no longer fits the files, offer a new plan for review. If a write might
have partly succeeded, help the caller inspect and finish it. A blind
retry can undo someone else’s correction.
