# Flow scenario F7: coder harness and hooks

**Test:** [`crates/fabricate-daemon/tests/flow_coder_hooks.rs`](../../crates/fabricate-daemon/tests/flow_coder_hooks.rs).
**Run:** `cargo test -p fabricate-daemon --test flow_coder_hooks`.

Real `fabricated` processes (the daemon, and `work` processes for the
`specs`, `grill` and `coder` lanes), a real git checkout and worktree, a fake
reviewer, and a fake coder whose behaviour is set per attempt. Harness:
[docs/coder.md](../coder.md). Workers: [docs/workers.md](../workers.md).

| Case | Shows |
|---|---|
| `f7_issue_spec_plan_grill_code_fail_revise_done_reject_revise_done` | `open T-7`; `spec.saved` → `spec.linted`; a plan the reviewer objects to → `plan.revise`; revised in place → `plan.approved`, which alone starts the coder; attempt 1 fails the TDD hook → `code.failed` (stage `tdd`) → back to the coder; attempt 2, briefed with the failure and run only in the code phase (the red proof is kept), → `code.done` with the changed files; the acceptance test passes in the worktree and the checkout is untouched; the briefing hook's output is in the brief; review sends `code.rejected` → attempt 3 gets the reason → `code.done`; `state` keeps all four entries; the staged lanes' slots are free |
| `f7_repeated_failure_escalates_for_re_spec_and_blocks_until_it_changes` | three failures → `code.escalated` → planner lane; the attempted code is still in the worktree; the same plan approved again → `code.blocked`; after a re-spec it is coded on the same worktree → `code.done` |
| `f7_code_written_before_the_test_is_refused_as_not_test_first` | a coder that edits `src/` in the test phase → `code.failed` at `test-first`, naming the file |
| `f7_a_slow_coder_in_its_own_process_does_not_hold_the_factory` | the coder blocks in its code phase (on a FIFO, no timers); meanwhile the daemon routes and the specs worker lints a new spec, and `state` shows the coder's order active; released, it reports `code.done`, routed to review |

Not covered: merge hooks and opening a pull request (the rest of the coder
harness and merge exit), and a real coder CLI.
