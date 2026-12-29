# F17: a linted spec becomes a plan the grill approves

`crates/fabricate-daemon/tests/flow_plan_writer.rs`: real `fabricated`
processes, a scripted plan writer and a scripted grill reviewer. Written by Qwen
Code from specs on 2026-12-10. `spec.saved` goes to spec-lint, `spec.linted`
(with the ticket) to the plan-writer lane, `plan.saved` to the grill,
`plan.approved` to the operator lane. A plan writer that never passes the check
ends in `plan.write.escalated` with no plan file.

The same `plan-writer` stage handles `plan.revise` too: a failed grill round
revises the plan in place (keeping its `## Grill history`) and re-saves it as
`plan.saved`, so an unattended run does not stall on a defective plan. See
[docs/specs.md](../specs.md) "The grill" and
[`crates/fabricate-core/tests/plan_revise.rs`](../../crates/fabricate-core/tests/plan_revise.rs).

Not shown here: a real model as plan writer (see
[qwen-coder.md](../qwen-coder.md) for the real run, if it has been done).
