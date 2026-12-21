# Flow scenario F11: gates and System 1

**Test:** [`crates/fabricate-daemon/tests/flow_gates.rs`](../../crates/fabricate-daemon/tests/flow_gates.rs).
**Run:** `cargo test -p fabricate-daemon --test flow_gates`.

The gates without the GUI. Real `fabricated` processes (the dispatcher, and
`work` processes for the `coder`, `gate` and `merge` lanes), real git and
worktrees, a local bare remote, a fake coder and a fake `gh`. No real forge,
no model.
Design: [docs/gates.md](../gates.md), [docs/system1.md](../system1.md).

| Case | Shows |
|---|---|
| `f11_a_good_change_passes_the_gate_and_goes_on_to_the_merge` | `plan.approved` → `code.done` → `gate.passed` (default checks: acceptance, spec conformance, blast radius) → merge → `pr.opened`, routed to review; the gate record is `passed` |
| `f11_a_failing_gate_goes_back_to_the_coder_and_the_revision_passes` | a failing `tests` command check → `gate.failed` with the reason → coder revises in place (attempt 2) → `code.done` → `gate.passed` → `pr.opened`; the failure count is back to 0 |
| `f11_a_change_that_keeps_failing_escalates_instead_of_spiralling` | two failed gate runs → `gate.escalated` (back for re-spec) to the operator, nothing merged; a later `gate.requested` answers `gate.blocked` without running checks |
| `f11_system1_holds_a_change_until_the_operator_resolves_it` | the rule-based System 1 adapter holds a change touching a held path → `gate.held` to the operator, nothing merged; `fabricated resolve T-11 pass` → `gate.resolve` → `gate.passed` (with `resolved_by`) → `pr.opened`; resolving again finishes the job failed, "not held" |
| `f11_a_local_engine_decides_through_the_command_adapter` | a local engine script speaking the `fabricate.system1.v1` JSON protocol decides; its verdict, confidence and reason are in the gate report |
| `f11_a_running_gate_worker_works_on_events_alone` | the live daemon and three workers: `plan.approved` → `code.done` → `gate.passed` → `pr.opened` → routed to review |

Not covered in a flow (covered in the core tests): coverage (fail-closed,
LCOV), blast-radius limits and denied paths, spec conformance failures, a
gate on `pr.opened` with committed work, a System 1 engine that is down.
