# F19: a control message is routed like any event

`crates/fabricate-daemon/tests/flow_control.rs`: a real `fabricated control`
child process and a raw `UnixStream` client. Written by Qwen Code from a
spec on 2026-12-11. The command handler on its own is covered by
`crates/fabricate-core/tests/control.rs`.

1. `{"cmd":"emit","kind":"demo.hello",...}` over the socket gets an ok reply;
   `fabricated drain`, with a route `demo.hello` -> operator lane, puts that
   event on the operator lane.
2. `{"cmd":"open","ticket":"T-1"}` over the socket, then `drain`, makes the
   worktree (`ticket_opened`).
3. A second listener on the same socket is refused; after the first is
   killed, a new listener replaces the stale socket file and answers again.
4. The socket directory is 0700 and the socket 0600.

On the first attempt the test hung: replies sat in a `BufWriter` until the
client closed the connection. Qwen Code found it and made the writes
unbuffered.

5. A live daemon (added 2026-12-13, spec s10): a real `fabricated run`
   waits for `ready`, then the real `fabricated control` listener starts
   beside it. An `open` command for `T-1` over the socket gets an ok
   reply, and the daemon prints `ticket_opened` for `T-1` on its own; the
   worktree `wt/T-1` exists. Nothing calls `drain`. A bad command
   (`cmd` = `nope`) still gets an error reply while both run.

Not shown: a non-Unix platform, `emit` and `close` through a running daemon
(the live test uses `open` only; `emit` is shown with `drain` by hand, and
`close` only in the handler tests), many clients at once, a client that
never sends a newline.
