# F20: a signed issue-opened delivery starts the planner

`crates/fabricate-daemon/tests/flow_issue_webhook.rs`: a real `fabricated
webhook` child process on `127.0.0.1:0`, a raw `TcpStream` client that POSTs
signed deliveries, a fake `gh`, a scripted planner (`sh`) and a real git
checkout. Written by Qwen Code from a spec on 2026-12-11.

The bridge is a new lane stage, `stage = "issue-source"`. It turns a
`forge.issue.opened` event into what `fabricated issue <n>` does: the issue
file `<state_root>/issues/<n>.md`, `ticket.opened` for `GH-<n>`, and the
`issue.fetched` that the planner lane picks up. The config routes
`forge.issue.opened` -> issue-source, `issue.fetched` -> planner and
`spec.saved` -> specs.

1. A signed `issues`/`opened` delivery for issue 1 in `demo/demo` is POSTed to
   the listener and answered 202. `fabricated drain` routes
   `forge.issue.opened` to the issue-source lane.
2. `fabricated work issue-source --drain` fetches the issue through the fake
   `gh`, writes `root/issues/1.md`, emits `ticket.opened` for `GH-1` and
   announces `issue.fetched` for `GH-1`.
3. The next `drain` makes the worktree `wt/GH-1` and routes `issue.fetched` to
   the planner lane; `fabricated work planner --drain` produces `spec.saved`
   for `GH-1`.
4. A signed `issues`/`opened` delivery whose repository is `other/thing` ends
   as `issue.skipped` with reason `other-repo`: no `issues` directory and no
   `gh issue view`.
5. When `fabricated issue 1` ran first, the later delivery ends as
   `issue.skipped` with reason `already-fetched`, and the `gh` log still has
   one `issue view`.
6. When the fake `gh` exits 1, the issue-source job is reported failed with
   the forge's message (404), and there is no `issue.fetched` and no file.
7. Signed `issues`/`reopened` and `issues`/`labeled` deliveries are not routed
   to the issue source: it gets no work order, and nothing is fetched.
8. Half-done fetches (spec s8, added 2026-12-11). The already-fetched skip now
   needs an `issue.fetched` for that issue in the inbox (pending or
   processed), not just the file. With the file there and no `issue.fetched`,
   a later delivery completes the fetch from the file: no forge call (the gh
   log has no `issue view`), `ticket.opened` only if none for `GH-<n>` exists
   (exactly one in the inbox afterwards), then `issue.fetched`, and the
   worktree follows on the next drain. This is shown for the file with no
   events, and for the file plus `ticket.opened` from `fabricated open GH-1`.
   A second delivery after completion is `issue.skipped`, `already-fetched`.

9. A running daemon (spec s9, added 2026-12-11). The test
   `f20_a_running_daemon_carries_a_delivery_to_spec_saved` starts a real
   `fabricated run`, a live `fabricated work issue-source` and a live
   `fabricated work planner`, and the `fabricated webhook` listener, then POSTs
   one signed delivery. After that nothing is driven by hand (no `drain`, no
   `work --drain`): the daemon and the two workers react to filesystem events
   only. The issue-source worker reports `issue.fetched` for `GH-1`, the
   planner worker reports `spec.saved` for `GH-1`, the daemon prints `routed`
   for the specs lane, `wt/GH-1` and `root/issues/1.md` exist and the fake
   `gh` saw one `issue view`. The daemon does not run the stages itself: it
   routes and makes worktrees, each lane's stage runs in its own `work`
   process, and the webhook is its own process too.

Not shown: a real GitHub delivery (the POSTs are signed by the test, not sent
by GitHub), a real `gh` reading the issue, a real model as the planner, a
daemon, workers and listener kept up for days (the live test runs for a
fraction of a second). The tests in items 1 to 8 still drain and work by hand.
The specs lane is routed from `spec.saved` but its stage is not worked in this
test. The
crash windows are shown by writing their leftovers by hand (the issue file,
or the file plus `ticket.opened`), not by killing a process mid-run. The
completion happens when a *new* issue-source job for the issue runs (a new
delivery with a different delivery id, or a re-queued job): the webhook still
answers a repeated delivery id with 202 and writes no event, so a redelivery
of the very same id cannot trigger it. The `fabricated issue` command had its
own window (it emitted `issue.fetched` before `ticket.opened`, so a crash between
them started the planner on a ticket that was never opened, and a re-run announced
the issue twice). Since 2026-12-13 (spec s18) it shares the stage order: `ticket.opened`
first, `issue.fetched` last, so a re-run after a crash completes with one
`issue.fetched`. Shown by a re-run after a ticket-only leftover, not by killing a
process mid-run.
