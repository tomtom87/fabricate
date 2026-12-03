# Flow scenario F4: a ticket gets a worktree, with the backend this machine can use

**Test:** [`crates/fabricate-daemon/tests/flow_ticket_worktree.rs`](../../crates/fabricate-daemon/tests/flow_ticket_worktree.rs).
**Run:** `cargo test -p fabricate-daemon --test flow_ticket_worktree`.

## What happens

1. `fabricated open T-1 [--base REF]` emits `ticket.opened`.
2. The dispatcher validates it (ticket id, base ref, a configured
   `repo.checkout`, no unrecorded directory in the way) before it creates
   anything. A bad request is rejected with a reason.
3. It probes the machine and records the result in
   `<state_root>/state/machine.json`:
   - git version (parsed from `git --version`),
   - the filesystem of the worktrees directory (from `/proc/self/mountinfo`
     on Linux, `mount` on macOS), shown as a hint,
   - whether reflinks really work there. This is the deciding test: a `cp
     --reflink=always` (macOS `cp -c`) of a scratch file in the worktrees
     directory. A filesystem name alone is not enough (XFS needs reflink=1),
   - whether `git-coworktree` is installed and on the same filesystem as the
     checkout.
4. It picks the backend, with the reason:
   - **coworktree** only if git >= 2.36, reflinks work, the checkout and
     worktrees share a filesystem, and `git-coworktree` is installed;
   - otherwise **plain** `git worktree add`, and the reason says which test
     failed. It never falls back silently from a chosen backend: if the
     chosen tool fails, the open is rejected with git's message.
   `[worktrees] backend = "plain"` forces plain.
5. It creates `<worktrees.root>/<ticket>` on branch `fabricate/<ticket>`,
   writes `state/tickets/<ticket>.json` (backend, reason, path, branch, base),
   and emits `ticket.worktree.ready`.
6. Replaying `ticket.opened` for an open ticket changes nothing.

Which backend is active is therefore in two places: `state` shows
`machine.backend` (the latest probe) and each ticket's own `backend` (what
made its worktree).

`fabricated probe` prints the same profile read-only: no lock, no files
created, safe beside a running daemon. `fabricated run` records the profile
before it prints `ready`.

## Cases (real processes, real git)

| Case | Shows |
|---|---|
| `f4_a_capable_machine_opens_the_ticket_with_git_coworktree` | git 2.47.3 and working reflinks: `git-coworktree add -b fabricate/T-1 <path>` is run from the checkout, the worktree exists, backend `coworktree` is on the ticket and in machine state |
| `f4_a_disk_without_reflinks_falls_back_to_plain_git_worktree` | `cp` fails with "Operation not supported": plain, reason says so, `git-coworktree` is never run |
| `f4_an_old_git_falls_back_to_plain_git_worktree` | git 2.34.1: plain, reason names 2.34.1 and 2.36 |
| `f4_replaying_an_open_ticket_and_rejecting_a_bad_id` | replay touches nothing; `../escape` is rejected and creates nothing |
| `f4_probe_is_read_only_and_agrees_with_what_a_ticket_uses` | `probe` creates neither the worktrees root nor state, and its backend is the one the ticket then uses |
| `f4_a_running_daemon_opens_tickets_and_reports_state_and_probe_alongside` | the live daemon probes before `ready`, opens a ticket on an event, and `state` and `probe` work next to it |
| `f4_on_this_machine_with_its_real_tools_the_ticket_and_the_probe_agree` | no fakes: whatever this machine supports, the probe and the ticket agree and the worktree is registered with git |

The capable-machine and fallback cases use fake `git`, `cp` and
`git-coworktree` scripts (through `[tools]`) that delegate to the real git, so
both backends are exercised on any box. The one case with real tools runs
plain on a machine without reflinks (this box is ext4) and coworktree on
btrfs, XFS (reflink=1) or APFS with the tool installed. A real
copy-on-write run has not been done on this box.
