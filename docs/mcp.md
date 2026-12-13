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
  `tools` and `resources`. `ping`, `tools/list`, `resources/list` and `resources/read` work;
  notifications are never answered.
- No network listener, no timers, no threads, no new dependencies, and no lock
  (like `state`), so it is safe next to a running daemon.
- Reads (`factory_status`, `get_metrics`, `tail_logs`, `list_tickets`, `get_ticket`, `get_config`, `project_status`, `code_graph`) use the same
  code as `fabricated state`, `metrics` and `log`, plus one read-only ticket view. Changes
  (`emit_event`, `open_ticket`, `close_ticket`, `pm_decide`, `resolve_gate`) go over the existing [control socket](control.md), so its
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
| `list_tickets` | none | every tracked ticket in plain context (see below) |
| `get_ticket` | `ticket` string | one ticket in full (see below); an unknown ticket is a tool error |
| `get_config` | none | the factory's configuration, with no secret values (see below); the JSON `fabricated config` prints |
| `project_status` | none | version, repo, ticket counts, gate pass rate and what waits on a human (see below); the JSON `fabricated project-status` prints |
| `code_graph` | none | the managed repo's crate dependency graph (see below); the JSON `fabricated graph` prints |
| `pm_decide` | `ticket` string, `decision` one of `approve`, `revise`, `respec`, `note?` string, `by?` string (default `mcp`) | the control reply for the plant manager's decision (`ok`, `event_id`, `kind`, `revision`, `decision`, `posted`, `post_error?`) |
| `resolve_gate` | `ticket` string, `decision` one of `pass`, `fail`, `reason?` string, `by?` string (default `mcp`) | the control reply for `gate.resolve`; refused unless the ticket's gate is held |

A tool result is one text content item holding the JSON value, with `isError`
false. A failure at run time (no control socket, a refused kind, an inbox error)
is `isError` true with the message as text, not a JSON-RPC error. An unknown tool,
a missing or wrongly typed argument, or an unknown argument is a JSON-RPC
`-32602 Invalid params`.

## Ticket context

`list_tickets` and `get_ticket` answer in words, not bare ticket numbers. A ticket is tracked
when it has a ticket record or appears in the inbox history. Each entry has `ticket`, `title`
(the first heading of its spec, else the fetched issue's title), `open`, `branch`, `stage` and
`status` (from its last event), `last_event`, `plan`, `code`, `gate`, `pm` and `pr` status, and
`active`: the lane jobs running for it. `get_ticket` adds the full `record`, `spec` text (first
16000 bytes), `plan_record`, `code_record`, `gate_record`, `pm_record`, `merge_record` and its last
20 `events`. Both are read-only and take no lock.

## Configuration and project status

`get_config` (`fabricated config`) returns the effective values: `factory` (`name`, `state_root`), `repo`
(null, or `forge`, `owner`, `name`, `full_name`, `checkout`), `paths`, `workers` (`lanes`, `routes`, `watchdog`),
`coders` (`coder`, `planner`, `plan_writer`, `grill`), `ci` (`checks`, `max_failures`, `base`, `readiness`, `hooks`,
`merge`), `system1`, `specs` (`limits`), `webhook`, `plant_manager` and `secrets`. It never contains a secret:
`webhook.secret_configured`, `ci.merge.token_configured` and `secrets.count` are only booleans and a count.

`project_status` (`fabricated project-status`) returns `version` (the workspace semver), `factory`, `repo`, `tickets`
(`total`, `open`, `closed`, `in_progress`, `held_gates`, `escalated`, `awaiting_pm` and `items` for every open ticket),
`gates` (`passed`, `failed`, `pass_rate_percent`, null with no results), `code` (`done`, `failed`, `rejected`,
`escalated`) and `attention`: one entry per reason (`awaiting_pm`, `held_gate`, `escalated`) per open ticket, which is
everything waiting on a human. Both are read-only and take no lock.

## Code graph

`code_graph` (`fabricated graph`) returns the managed repo's crate dependency graph, built from
`cargo metadata --format-version 1 --no-deps` run in `repo.checkout`: `repo`, `checkout`, `ok`, `error`,
`nodes`, `edges` and `counts` (`nodes`, `edges`). Each node is a workspace crate: `id` and `name` (the crate name),
`kind` (`crate`), `version` and `path` (its directory relative to the workspace root, `.` for a root package).
Each edge is `from`, `to` (crate names; `from` depends on `to`) and `kind` (`normal`, `dev` or `build`);
dependencies on crates outside the workspace are left out. Nodes are sorted by name, edges by (from, to, kind).
When no checkout is configured, the checkout has no `Cargo.toml`, or `cargo metadata` fails, the result is the same
object with `ok` false, an `error` text and empty `nodes`/`edges` (the CLI still exits 0). Top-level modules are not
included yet. Read-only, takes no lock.

## Resources

Seven fixed JSON resources read through the same code as the tools (`resources/list`,
`resources/read`; `mimeType` `application/json`): `fabricate://state` (`factory_status`),
`fabricate://metrics` (`get_metrics`), `fabricate://logs/recent` (`tail_logs`, last 20) and
`fabricate://tickets` (`list_tickets`), `fabricate://config` (`get_config`), `fabricate://project` (`project_status`) and `fabricate://graph` (`code_graph`). An unknown or missing uri is `-32602`; a read that fails at
run time is `-32603`.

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
