# Flow scenario F8: a canary ticket ends with a pull request

**Test:** [`crates/fabricate-daemon/tests/flow_merge_pr.rs`](../../crates/fabricate-daemon/tests/flow_merge_pr.rs).
**Run:** `cargo test -p fabricate-daemon --test flow_merge_pr`.

The coder harness and merge exit. Real `fabricated` processes (the daemon and
`work` processes for the `grill`, `coder` and `merge` lanes), real git, a
**local bare repository as the remote**, a **fake `gh`** that logs every call
and never prints its token, and fake reviewer and coder scripts. No real
forge is contacted.
Design: [docs/merge.md](../merge.md).

| Case | Shows |
|---|---|
| `f8_a_canary_ticket_ends_with_a_pull_request_opened_announced_and_routed` | `open T-8`; `plan.saved` → `plan.approved` → `code.done` → `pr.opened`; one commit by the bot with exactly the spec's two files; the branch on the bare remote at that commit; the checkout untouched; one `gh pr create` with the head, base, title and the token in the environment; `pr.opened` queued on the review lane; the merge record in `state`; the token appears nowhere under the factory |
| `f8_a_token_that_cannot_open_the_pr_is_reported_and_nothing_is_worked_around` | the fake forge answers 403: `merge.failed` (`refused: true`) to the operator lane; the branch is pushed; `gh` was called once and nothing else was tried; with a working token the same `code.done` opens the PR with no second commit |
| `f8_a_hook_that_fails_at_merge_goes_back_to_the_coder_and_then_escalates` | an end-of-task hook that fails only at merge → `code.rejected` → coder → `code.done` → `code.rejected` → `code.escalated` to the planner; nothing committed, pushed or opened, and `gh` never called |
| `f8_a_running_merge_worker_opens_the_pr_on_events_alone` | the live daemon and merge worker: `code.done` → dispatched → `pr.opened` → routed to review, driven by events |

Not covered in this flow: a real GitHub (it uses a fake `gh`; the adapter was run once against the real `gh` outside the flows, see [forge-probe.md](../forge-probe.md)), merging
the pull request, CI gates.
