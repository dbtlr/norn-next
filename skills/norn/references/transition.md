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
