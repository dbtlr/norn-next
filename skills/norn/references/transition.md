# Check and prepare a version change

Use the **new executable** for both commands. A managed installer runs these steps itself. For manual preparation, save the check report in a private location and keep it intact.

```sh
norn serve --check --format json > report.json
```

Read stdout even when the check exits nonzero. It uses local readers without starting or asking the running host. It checks configuration, token and service formats, receipts, transition ledger, registrations, vault roots, schemas and derived-index metadata. It reads no notes.

- **0** — compatible or lossless work, such as rebuilding the index while retaining embeddings.
- **8** — a decision is required. Identify unavailable vaults and any embeddings that would be discarded.
- **9** — blocked. Inspect each refusal’s path and remedy. Resolve it and check again before replacing the binary.

After the user reviews the report and approves preparation, run the following command.

```sh
norn serve --prepare --report report.json
```

This records the change through the running host, or locally if none runs. Use `--report -` for stdin. For separately approved exceptions add `--approve-regeneration NAME` for each affected vault or `--allow-offline` to defer checks on offline roots when required.

A stale report requires a new check and review. For `serve/host-unprepared`, the old host needs to stop before preparation. Exit 0 returns a receipt. On exit 7 inspect vault status before retrying.

# Move from legacy Norn 0.48.3

Nothing is converted or reported. Norn ignores `.norn/config.yaml` and `NORN_ROOT`, so a compatible check does not mean old rules apply. On a disposable copy, write the rules in `.norn/schema.yaml` and reload. Then compare `describe`, `find`, `validate` and write previews before connecting agents. Select with `--vault` or `-C`.

- `--text x` compares a field. `--matches x` finds words, `'x*'` prefixes, never fragments.
- Repeat `--not-eq` for `--not-in`.
- No link follows an alias: name the confirmed note, keep the alias as display text.
- `vault.repair` only planned. `repair` writes: call `preview`.
