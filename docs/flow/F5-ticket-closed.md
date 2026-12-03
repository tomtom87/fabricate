# Flow scenario F5: closing a ticket removes its worktree

**Test:** [`crates/fabricate-daemon/tests/flow_ticket_closed.rs`](../../crates/fabricate-daemon/tests/flow_ticket_closed.rs).
**Run:** `cargo test -p fabricate-daemon --test flow_ticket_closed`.

## What happens

1. `fabricated close T-1` emits `ticket.closed`.
2. The dispatcher validates the ticket id before it touches anything. A
   bad id is rejected with a reason.
3. If there is no ticket record and no worktree directory, this is a
   replay (or a close of a ticket that was never opened): the event is
   processed, `removed` is false, and nothing is touched. An unrecorded
   directory in the way is rejected and left alone.
4. If there is a record, it removes the worktree with the **same backend
   that created it** (not a fresh probe):
   - **coworktree:** `git-coworktree remove <path>` from the checkout,
   - **plain:** `git -C <checkout> worktree remove <path>`.
   It never uses `--force`. A dirty worktree is refused with git's
   message, and the files and the record stay. A missing tool is an
   error, not a silent fallback to the other backend.
5. It drops `state/tickets/<ticket>.json` and emits
   `ticket.worktree.removed`. The branch `fabricate/<ticket>` is left in
   the repository: closing the lane does not delete the work. A worktree
   directory that has already vanished still drops a stale record.

`close`, like `open`, only writes to the inbox; `run` or `drain` does
the work and holds the single-writer lock. There is no timer: the
cleanup runs when the event arrives.

## Cases (real processes, real git)

| Case | Shows |
|---|---|
| `f5_closing_a_ticket_removes_the_worktree_and_keeps_the_branch` | after a plain open, `close` deletes the worktree, unregisters it with git, drops the ticket from `state`, and leaves `fabricate/T-30` |
| `f5_a_capable_machine_closes_with_git_coworktree_remove` | the second git-coworktree call is `remove <path>` from the checkout |
| `f5_replaying_a_close_and_rejecting_a_dirty_worktree` | a dirty worktree is refused and kept; after it is cleaned, close succeeds once and a replay reports `removed: false` |
| `f5_a_running_daemon_closes_tickets_and_reports_state_alongside` | the live daemon closes on the event; `state` next to it shows no tickets |
| `f5_on_this_machine_with_its_real_tools_open_then_close_agrees` | no fakes: the backend used to close is the one used to open, and the worktree is gone |

The capable-machine case uses the same fake `[tools]` scripts as F4, so
both backends are exercised on any box.
