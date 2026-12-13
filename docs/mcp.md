# The MCP server

`fabricated --config fabricate.toml mcp` speaks the [Model Context
Protocol](https://modelcontextprotocol.io) over **stdio** so an MCP client
(Claude Code, Claude Desktop, Cursor, Qwen Code CLI, OpenCode, Grok, ...) can read and steer the factory
without a bespoke chat client.

- Transport: newline-delimited JSON-RPC 2.0. One message per line on stdin, one
  response per line on stdout. Nothing else is ever written to stdout
  (diagnostics go to stderr). It exits 0 when stdin closes.
- Protocol: it answers `initialize` with the client's `protocolVersion` when it is
  one of `2025-06-18`, `2025-03-26`, `2024-11-05`, else `2025-06-18`. Capabilities:
  `tools` only. `ping` and `tools/list` work; notifications are never answered.
- No network listener, no timers, no threads, no new dependencies, and no lock
  (like `state`), so it is safe next to a running daemon.
- Reads (`factory_status`, `get_metrics`, `tail_logs`) use the same code as
  `fabricated state`, `metrics` and `log`. Changes (`emit_event`, `open_ticket`,
  `close_ticket`) go over the existing [control socket](control.md), so its
  invariants (dispatcher-owned kinds refused, ticket name checks) stay the single
  source of truth. They need `fabricated control` to be running (Unix only);
  otherwise the tool returns an error that says the control channel is "not running".

## Tools

| Tool | Arguments | Result |
|---|---|---|
| `factory_status` | none | the JSON `fabricated state` prints |
| `get_metrics` | `since_ms?` integer >= 0 | the [metrics](metrics.md) summary |
| `tail_logs` | `last?` integer >= 0 (default 20), `kind?` string (`gate.*` is a prefix match) | the last events, oldest first |
| `emit_event` | `kind` string, `payload?` object, `source?` string (default `mcp`) | the control reply (`ok`, `event_id`, `kind`) |
| `open_ticket` | `ticket` string, `base?` string | the control reply for `ticket.opened` |
| `close_ticket` | `ticket` string | the control reply for `ticket.closed` |

A tool result is one text content item holding the JSON value, with `isError`
false. A failure at run time (no control socket, a refused kind, an inbox error)
is `isError` true with the message as text, not a JSON-RPC error. An unknown tool,
a missing or wrongly typed argument, or an unknown argument is a JSON-RPC
`-32602 Invalid params`.

## Quick setup

Use absolute paths. The server needs the factory's `fabricate.toml`; to use the
change tools also run `fabricated --config /abs/fabricate.toml control` in another terminal.

### Claude Code

```sh
claude mcp add fabricate -- fabricated --config /abs/path/fabricate.toml mcp
```

### Qwen Code CLI

```sh
qwen mcp add fabricate fabricated -- --config /abs/path/fabricate.toml mcp
```

(or add the same entry under `mcpServers` in `~/.qwen/settings.json`, shown below).

### Cursor, Claude Desktop and other JSON-config clients

Cursor: `.cursor/mcp.json` (project) or `~/.cursor/mcp.json`. Claude Desktop:
`claude_desktop_config.json`. Qwen Code: `~/.qwen/settings.json`.

```json
{
  "mcpServers": {
    "fabricate": {
      "command": "fabricated",
      "args": ["--config", "/abs/path/fabricate.toml", "mcp"]
    }
  }
}
```

## Try it by hand

```sh
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' \
| fabricated --config fabricate.toml mcp
```
