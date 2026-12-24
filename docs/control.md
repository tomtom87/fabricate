# The control channel

The control channel lets a local tool (a script or another local tool) send
commands to the factory. Each command is one line of JSON, and each gets one
line of JSON back. Commands emit events into the inbox, the same
contract `fabricated emit` uses; the running daemon (or the next
`fabricated drain`) routes them like any other event. The one exception is
`metrics`, which is read-only. The control channel never changes a lane
directly.

## Commands

| Command | Emits |
|---|---|
| `{"cmd":"emit","kind":"<kind>","payload":{...},"source":"<s>"}` | an event of `<kind>` (payload defaults to `{}`, source to `control`) |
| `{"cmd":"open","ticket":"T-1","base":"<ref>"}` | `ticket.opened` |
| `{"cmd":"close","ticket":"T-1"}` | `ticket.closed` |
| `{"cmd":"decide","ticket":"T-1","decision":"approve","note":"..","by":".."}` | the plant manager's decision (a `pm.*` event); `decision` is `approve`, `revise` or `respec`, `by` defaults to `control`; replies `{"ok":true,"event_id","kind","revision","decision","posted"}` plus `post_error` if the comment failed |
| `{"cmd":"resolve","ticket":"T-1","decision":"pass","reason":"..","by":".."}` | `gate.resolve`; `decision` is `pass` or `fail`; refused unless the ticket's gate is held |
| `{"cmd":"metrics","since_ms":N}` | nothing (read-only; `since_ms` optional); replies `{"ok":true,"metrics":{...}}`, see [metrics.md](metrics.md) |

`open` with no `base` starts the ticket from the fetched remote base: the
dispatcher first runs `git fetch <remote> <base>` in the `[repo] checkout`
(best effort — a failed fetch is not an error and rejects nothing), letting
`<remote>` be `[merge] remote` (default `origin`) and `<base>` be `[merge]
base` (default `main`). When `<remote>/<base>` exists afterwards the
worktree and its `fabricate/<ticket>` branch start from it and the ticket's
`base` is `<remote>/<base>`; when it does not (no such remote, a failed
fetch, never fetched) they start from the checkout's HEAD with a null
`base`. A named `base` is used as-is, with no fetch. The fetch updates only
remote-tracking refs: the checkout's own branch, HEAD and working tree are
never changed.

A reply is `{"ok":true,"event_id":"...","kind":"..."}` or
`{"ok":false,"error":"..."}`. Bad JSON, an unknown `cmd`, a missing field
and an invalid ticket name are errors, not panics, and emit nothing. Kinds
the dispatcher owns (`job.*`, `ticket.worktree.*`) are refused, so a control
client cannot make scheduler or worktree decisions.

## The socket

`fabricated control` (Unix only) is a long-running process that listens on
`<state_root>/control/control.sock`. It prints one JSON line
`{"status":"listening","socket":"<path>"}` once bound, then blocks in
`accept()` with a thread per connection. There are no timers (RULES §1).

- The directory is created with mode 0700 and the socket with 0600, so only
  the user can connect.
- If the socket file exists, the new listener tries to connect to it. If
  something answers, it fails with
  `fabricated: a control socket is already in use at <path>`; if the connect
  is refused, the stale file is removed and the listener goes on.
- Each reply is written straight to the connection, so a client can send
  several commands on one connection and read a reply after each.
- It takes no lock and runs next to the daemon.

There is no authentication beyond the file modes, and no remote transport:
it is a local socket on purpose.

One flow test (F19 item 5) shows a running `fabricated run` daemon opening a
ticket's worktree from an `open` command on the socket, with no `drain` by
hand.

Code: `crates/fabricate-core/src/control.rs` (`handle_line`); the command is
in `crates/fabricate-daemon/src/main.rs`. Flow: [F19](flow/F19-control.md).

## Remote HTTP control API (s48)

`fabricated control --http <addr> --token-env <VAR>` serves an authenticated
HTTP/1.1 JSON API for remote daemons. It needs no factory config. Once bound
it prints one JSON line with the address it is listening on (so
`127.0.0.1:0` works), then blocks in `accept()` with a thread per
connection. There are no timers; each connection has the same bounded read
timeout pattern as the webhook listener (`Duration::new(30, 0)`), and the
body is capped at 256 KiB.

- The single endpoint is `POST /api/v1/call` with body
  `{"method": "<name>", "params": {...}}`. It dispatches to the headless
  `gui_api` functions (`list_projects`, `project_status`, `code_graph`,
  `get_config`, `set_config`, `list_tickets`, `get_ticket`, `open_ticket`,
  plugins, plant manager, gates, `probe_hardware`, `wizard_check`,
  `onboard_repo`, ...), plus `ping`, which returns
  `{"ok": true, "version": "<crate version>"}`.
- Every request needs `Authorization: Bearer <token>`, compared in constant
  time with the value of the environment variable named by `--token-env`.
  A missing or wrong token gets `401`. Unknown methods and paths get `404`,
  other HTTP methods `405`, a bad body `400`, and an oversized body `413`.
- The server speaks plain HTTP. Reach it over Tailscale, an SSH tunnel or a
  TLS reverse proxy; do not expose it directly to the internet.

### Remote profiles

`remotes.toml` sits beside `projects.toml`. Each entry stores `name`, `url`
(`http://` or `https://`) and `token_env`, the **name** of the environment
variable that holds the bearer token. The token value is never written to
disk and never printed.

- `fabricated remotes [list]`
- `fabricated remotes add <name> <url> --token-env <VAR>`
- `fabricated remotes remove <name>`
- `fabricated remotes test <name>` calls `ping` on that remote.

### Driving a remote from the CLI

`fabricated --remote <name> call <method> [<json-params>]` sends one call to
the named remote. `--remote <name>` also works on the read-only commands
`projects`, `project-status`, `state`, `tickets`, `ticket <id>`, `config`,
`plugins`, `graph`, `probe` and `wizard`. It cannot be combined with
`--config` or `--all-projects`.

The built-in client (`remote_api::call_remote`) uses `std::net::TcpStream`
and speaks `http://` only. An `https://` profile is stored, but calling it
fails with a message that says to connect over Tailscale, an SSH tunnel or
a local reverse proxy using `http://`.

Code: `crates/fabricate-core/src/remotes.rs`,
`crates/fabricate-core/src/remote_api.rs`, the `gui_api` remote functions,
and `crates/fabricate-daemon/src/main.rs`. Tests:
`crates/fabricate-core/tests/remotes.rs`,
`crates/fabricate-core/tests/remote_api.rs` and
`crates/fabricate-daemon/tests/flow_remotes.rs`.
