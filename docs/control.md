# The control channel

The control channel lets a local tool (a script, a future GUI) send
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
