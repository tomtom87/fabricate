# Flow scenario F10: the hardware wizard

**Test:** [`crates/fabricate-daemon/tests/flow_wizard.rs`](../../crates/fabricate-daemon/tests/flow_wizard.rs).
**Run:** `cargo test -p fabricate-daemon --test flow_wizard`.

The hardware wizard exit (CLI side): a machine profile and a pass or fail
stability report, and whether coworktree savings apply. Real `fabricated`
processes (the daemon and a `work wizard` process), real git, scratch repos
in temp dirs only. Design: [docs/wizard.md](../wizard.md).

| Case | Shows |
|---|---|
| `f10_the_wizard_profiles_and_verifies_this_machine` | `fabricated wizard` runs `wizard.profiled` then `wizard.verified` and prints a pass summary with the tier, coworktree advice and the GPU line; `wizard.verified` is routed to the operator; `machine.json` has the CPU, RAM, disk and GPU numbers and the tier beside the git probe; the report has 2 flow runs, 0 failures and a canary with 5 passing steps and a dry-run pull request; nothing is left in the worktrees root |
| `f10_a_failing_flow_scenario_makes_the_report_and_the_exit_status_a_fail` | a failing `flow_commands` entry fails the report with its output kept, and the command exits non-zero; the profile is still written |
| `f10_a_wizard_that_cannot_run_says_what_is_missing` | a config without the wizard routes is told which route to add |
| `f10_autonomy_can_wait_for_a_passing_report_and_a_restart_keeps_the_hardware` | with `require_verified`, autonomy is off with a wizard reason until a pass; a daemon restart re-probes git and keeps the measured hardware and tier |
| `f10_a_running_wizard_worker_runs_on_events_alone` | the live daemon and worker: `wizard.requested` → dispatched → `wizard.profiled` → dispatched → `wizard.verified` → routed to the operator |

Not covered: a machine with a GPU (parsing and detection are covered in the
core tests with fake `nvidia-smi` and `system_profiler`), a machine where
coworktree applies in a real-process flow (covered in the core tests with a
fake `git-coworktree`).
