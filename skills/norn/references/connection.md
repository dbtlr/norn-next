# Connect a stdio client with `mcp`

For an existing MCP connection, start with `vault_list` and `{}` if the registration is unknown. Pass the vault on each vault-scoped tool call.

Before selecting a vault you can call MCP `help` with `{}` for the topic names. Use `{"topic":"repair"}` for one guide and read-only examples. Check `isError`, then read `structuredContent` or parse `content[0].text` as JSON. The examples grant no access.

For a client that starts a stdio process, use `norn mcp`. To connect only to an existing host on a specific port, configure the client to run this command.

```sh
norn --port 4100 mcp
```

The bridge translates one JSON-RPC message per line to the host’s `/mcp` endpoint. Keep stdout for protocol messages. Diagnostics go to stderr. The timeout applies per message. The bridge never resends a message after a lost response. Inspect affected paths before retrying a write.

## Manage HTTP access with `token list`, `token add` or `token revoke`

The host mints its first token at startup. Use the local CLI to list labels. Add or revoke a label only when authorized.

```sh
norn token list
norn token add laptop
norn token revoke laptop
```

Labels start with a lowercase letter or digit and can also contain dots, underscores and hyphens. The maximum length is 64 bytes. The last token cannot be revoked. Revocation takes effect on the next request.

The commands never print secrets. Configure the client with a bearer via its secret store or environment. The host stores tokens in `$XDG_CONFIG_HOME/norn/tokens.toml` (development uses `norn-dev`). Keep secrets out of chat and logs. MCP has no token management tools. A bearer also grants native token management and version preparation. Give it only to trusted clients.

The HTTP endpoint is `http://127.0.0.1:PORT/mcp` (default 28471 live, 28472 development). Use `Authorization: Bearer SECRET`. An external client cannot verify the host before sending the bearer. Prefer the stdio bridge when possible. It verifies the host and uses the channel token file itself.
