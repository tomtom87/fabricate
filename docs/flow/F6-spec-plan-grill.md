# Flow scenario F6: issue → spec → plan → grill

**Test:** [`crates/fabricate-daemon/tests/flow_spec_grill.rs`](../../crates/fabricate-daemon/tests/flow_spec_grill.rs).
**Run:** `cargo test -p fabricate-daemon --test flow_spec_grill`.

The specs, plans and grill exit: a sample ticket goes issue → spec → plan →
grill pass or fail, with history preserved in the repo. Real `fabricated`
processes, a real git checkout, and a fake reviewer script that logs each call
and objects while the plan says `BUG`. Format and rules:
[docs/specs.md](../specs.md).

| Case | Shows |
|---|---|
| `f6_issue_spec_plan_grill_fail_revise_pass_with_history_in_the_repo` | `open T-1` makes the ticket's worktree; `spec.saved` is linted on the `specs` lane → `spec.linted` → planner lane; a defective plan fails a fresh reviewer → `plan.revise` → planner lane, with the objection in the event; the plan is revised in place, re-saved, passes → `plan.approved` → coder lane; two reviewer calls; the plan file keeps both rounds, `state` shows the record, and after a commit `git show HEAD:plans/close-ticket.md` has the history |
| `f6_two_failed_rounds_escalate_and_only_a_respec_unblocks` | two failed rounds → `plan.escalated` → operator lane; a third save is `plan.blocked` with no reviewer call; after the spec changes, the revised plan is grilled from round 1 and passes |
| `f6_an_oversized_plan_is_reported_at_once_and_never_sent` | with `max_prompt_tokens = 2000` and a big listed file, `plan.oversized` reports the estimate and the limit, the reviewer is never called, and the plan's history says so |
| `f6_a_spec_that_breaks_the_rules_is_rejected_and_lint_says_why` | a spec with 3 code files → `spec.rejected` with a `code-files` finding; `fabricated lint` fails on it and is clean on the fixed spec |
| `f6_a_running_daemon_lints_and_grills_on_events_alone` | the live daemon lints and grills when the events land and routes the approval to the coder lane; `state` works next to it |
| `approval_clears_superseded_plan_jobs_from_operator` (core, `tests/dispatcher.rs`) | a `plan.approved` (and `plan.saved`) for a plan clears that plan's stale `plan.revise` and `plan.escalated` jobs from the stageless operator lane before the event is routed or rejected, leaves other plans' and other kinds' jobs in place, and the freed slot is filled through the normal scheduler |

The fake reviewer stands in for a real one (a Plant Manager CLI or a local
model run in a fresh session). Wiring a real reviewer is configuration:
`[grill] reviewer = ["<command>", "<args>"]`.
