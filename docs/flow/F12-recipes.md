# Flow scenario F12: recipes

**Test:** [`crates/fabricate-daemon/tests/flow_recipe.rs`](../../crates/fabricate-daemon/tests/flow_recipe.rs).
**Run:** `cargo test -p fabricate-daemon --test flow_recipe`.

M11's recipe and benchmark harness. Real `fabricated` processes, real git and
scratch repos, working from a copy of the shipped example,
[`recipes/baseline-cpu-only`](../../recipes/baseline-cpu-only/). No model, no
network, no telemetry. Design: [docs/recipes.md](../recipes.md).

| Case | Shows |
|---|---|
| `f12_check_confirms_the_schema_and_every_pin` | `recipe check` passes the example (fabricate, tool, config pins, with the recipe's SHA-256); a pinned file edited afterwards fails its pin with a `sha256` note and exits non-zero |
| `f12_check_names_a_wrong_version_and_a_missing_tool_and_a_bad_schema` | a wrong Fabricate pin ("not the pinned Fabricate"), a tool that is not there ("not found"), and an unknown tier plus an unknown field (reported as `invalid`) |
| `f12_run_writes_a_sealed_report_that_verify_accepts_and_tampering_breaks` | `recipe run` goes `recipe.requested` → `recipe.passed` → routed to the operator; the report has the pins, machine and tier, flow check (3 runs), the canary's 5 steps, timings and a digest, and no path; `verify` accepts it; a doctored number fails the seal and the numbers; a changed recipe no longer owns the report |
| `f12_a_recipe_that_fails_says_why_and_exits_non_zero` | a failing flow command makes a `fail` report with the reason and a non-zero exit; `verify` calls it consistent (and still non-zero, since it is a fail); `check` lists the extra command |
| `f12_a_pin_that_does_not_hold_stops_the_run_before_the_benchmark` | a wrong Fabricate pin → a fail report with no machine or benchmark, saying the benchmark was not run |
| `f12_a_running_recipe_worker_runs_on_events_alone` | the live daemon and a `work recipe` process: `emit recipe.requested` → dispatched → `recipe.passed` → routed; the report in `state/recipes/` verifies |
| `f12_the_committed_sample_report_belongs_to_the_example_recipe` | the report committed in `recipes/baseline-cpu-only/results/` verifies against the example, so changing the recipe forces a re-run |

Not covered in a flow (covered in the core tests): the version-requirement
grammar, every schema error, model pins, tier-not-reached with the numbers
kept, unmet `[expect]` minimums, stage errors for a missing recipe or a wrong
schema.
