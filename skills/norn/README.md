# Norn agent skill

Use the skill to work with a Markdown vault through a connected Norn MCP
server or the `norn` CLI. A narrow lookup needs only [SKILL.md](SKILL.md).
Open the linked guide for the job when you need more detail.

## Install

Copy the **whole `norn` directory**, including `references/`, into the
skills directory your harness reads. For example, install it as
`.agents/skills/norn/` or `.claude/skills/norn/` in a project or under your
user configuration. Keep the relative paths intact. Replace the tree when
upgrading to the skill that matches your Norn version.

The skill supplies instructions. Configure the MCP connection or install
the CLI separately. The [connection guide](references/connection.md)
covers stdio, HTTP and tokens. A caller with an existing connection needs
no shell for ordinary vault work.

## Maintaining the skill

Update the guide for the job and its tests in the same change as a command,
option or tool. Follow the conventions in the repository’s `docs/cli.md`.
Keep operator details out of everyday workflows. Link every new guide
directly from the entry with the task that calls for it.

- Index each CLI command once in backticks in a Markdown heading, including
  both words for a subcommand such as `vault list`. Put runnable examples
  in `sh` fences. The first example of a document change must preview.
- For a shared operation, follow its shell fence with a line such as
  `` MCP · `get` ``, then a `json` fence containing one line of arguments.
  Use real values. Show a write as `preview` with its `action`, never as
  the direct call. Describe dynamic
  handoffs such as the approval or next cursor beside the example.
- Keep MCP-only `help` calls inline. Every example a topic returns must
  match a paired example in the installed skill.
- Preserve warnings about incomplete answers and link coverage, distinguish
  previews from immediate writes, and keep approval and recovery instructions
  on the path that needs them.

### Token budgets

| Instructions loaded | Maximum tokens |
| --- | ---: |
| Entire `SKILL.md` including metadata and links | 600 |
| Each guide in `references/` | 1,000 |
| Entry plus every guide needed for a typical job | 1,500 |

Count each complete UTF-8 file separately with `o200k_base` and
`encode_ordinary`, once per job. Tool discovery and results are separate.
The checker measures every single guide with the entry. Add common jobs
that need several guides to `WORKFLOWS` in `scripts/skill/check_budget.py`,
including intermediate steps and recovery. If a job exceeds the limit,
remove repetition or split material by task. A required second link still
counts.

### Verify from the repository root

Use an isolated Python environment. The pinned tokenizer fetches its
digest-checked vocabulary on first use. Set `TIKTOKEN_CACHE_DIR` to a
populated cache for offline checks. Cargo tests need no tokenizer.

```sh
python3 -m pip install --only-binary=:all: -r scripts/skill/requirements.txt
python3 -m unittest discover -s scripts/skill -v
python3 scripts/skill/check_budget.py skills/norn
cargo test --locked -p norn --test serve_wire --test serve -- skill generated_cli
cargo test --locked -p norn --features induced-failure,counters --test serve_wire --test serve -- skill generated_cli
```

The Python tests check a fresh installation and exercise the limits and
links. Pass an installed directory in place of `skills/norn` to check that
copy. The Rust tests compare the linked guides with the command graph,
parse shell examples, validate paired tool arguments and run recipes on
disposable hosts. Report the entry, largest guide and largest workflow counts.
