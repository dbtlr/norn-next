# Obsidian 1.16.2 on Linux: the escaped bar outside a table

[results.json](results.json) records how Obsidian 1.16.2 read a wikilink whose
bar is written `\|`, observed on 2026-12-28.

## Method

The desktop build for Linux ran headless on a disposable vault with default
settings and no network. Each link was read from Obsidian's metadata cache and
then clicked in reading view. A case whose `method` is `cache` was read from the
cache only, and the control, whose `method` is `read`, was read in both places and
not clicked.

`opens` is the note the link reached, and `null` where Obsidian marked the link
unresolved. `highlighted` is the heading or block Obsidian highlighted, and
`null` where it highlighted none. `cache_target` is the target the cache held,
where it was noted.

## Findings

- `[[Target\|text]]` reaches `Target` in a paragraph, a list item, a callout, a
  quote, a heading, a table cell and a frontmatter property.
- In a paragraph, both `[[Target#Path C:\\|text]]` and `[[Target#Path C:\|text]]`
  reach a heading `Path C:\`.
- In a table cell, `[[Target#Path C:\|text]]` reaches it, and
  `[[Target#Path C:\\|text]]` is no link: the cell ends at the bar, each half is
  shown as text, and the row's last cell is no longer shown.
- A link to a missing heading opens the note and highlights nothing. Obsidian
  does not mark it unresolved.
- A note with both `Path C:` and `Path C:\` headings highlights the first of
  the two for `\|`, `\\|` and `|` alike. Obsidian ignores the backslash when it
  matches a heading.

## Where Norn differs

Norn reads no tables, so it takes the link of L25, which Obsidian cuts in two, for
a link that reaches its heading.

Norn matches a heading more exactly than Obsidian. It reports the missing
heading of L16. When a note holds both headings, `[[note#Path C:\|t]]` names
`Path C:` and `[[note#Path C:\\|t]]` names `Path C:\`, whatever their order, and
`[[note#Path C:|t]]` names `Path C:` only. Each link still reaches a heading that
is there. When a note holds only one of them, Norn reports two of these links as
missing their heading: `[[note#Path C:|t]]` where only `Path C:\` is there, and
`[[note#Path C:\\|t]]` where only `Path C:` is. Obsidian was observed on those two
spellings only where both headings stood.

## Evidence limits

The files in `results.json` reconstruct the observed inputs from the recorded
observations. They are not a copy of the vault Obsidian opened, and their names
and surrounding text are this record's own. Live preview, macOS, Windows and
mobile were not observed.
