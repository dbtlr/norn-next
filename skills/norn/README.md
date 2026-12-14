# norn skill

`SKILL.md` teaches a coding agent to work in a Markdown vault with the `norn`
CLI: selecting a vault, reading with filters, previewing and applying changes,
and reading exit statuses. It covers all 29 commands of the current command
set and is written from the command graph, so it describes what the tool does
today.

## Install

Copy this directory into the skills directory your agent harness reads, such
as `.agents/skills/norn/` or `.claude/skills/norn/` in a project, or the
equivalent directory in your user configuration. The harness loads `SKILL.md`
when its `description` matches the task.

## Keeping it current

The skill tracks the command set. Tests in `crates/norn/tests/` hold it to the
real command graph: every command line in its shell examples must parse, and it must name
exactly the commands the CLI has. Change the skill in the same change that
adds, renames or removes a command or option.
