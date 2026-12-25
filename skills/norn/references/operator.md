# Diagnose with `doctor` and `service status`

```sh
norn doctor --format json
```

MCP · `doctor_registry`

```json
{}
```

MCP returns the CLI’s `registry.report` when available. On CLI also inspect the user service.

```sh
norn service status
```

Start with these read-only checks, which start no host. `doctor` checks local configuration, the token file, host log and connection, then asks the host for registry health. Even on exit 24 the local report is on stdout. Use `norn vault status --vault notes` for one registered vault.

If writes are refused for the audit history, give the user the cause and remedy. Never run `doctor --recover-audit` or `--start-new` yourself: the user decides, and a new history ends the old record.

## Run `serve` in a terminal

Most vault commands start a host on demand. An explicit `--port` or `--config` connects only. To serve this channel in a terminal, run this. Ctrl-C drains requests.

```sh
norn serve --port 4100
```

## Enable with `service install` or remove with `service uninstall`

Choose the authorized action. These are alternatives.

```sh
norn service install
norn service start
norn service restart
norn service stop
norn service uninstall
```

Installation enables a systemd user unit on Linux or LaunchAgent on macOS at login. It uses this executable and channel. Add `--no-start` to enable without starting. Reinstalling leaves a matching service unchanged. The host mints the first token.

## Choose `service start`, `service restart` or `service stop`

- Start takes over an on-demand host. An explicit foreground host stays running on conflict (22).
- Stop drains the managed host. The unit stays enabled at login and a later vault request can start an on-demand host.
- Uninstall keeps the executable, data, configuration and tokens.
- If the definition pins another `XDG_CONFIG_HOME`, manage it from that installation. Without a service manager, status reports unknown and changes fail with exit 25.

Service commands take no vault, port or config flags.
