# F16: an issue becomes a spec

`crates/fabricate-daemon/tests/flow_planner.rs`, real `fabricated` processes, a
fake `gh` and a scripted planner (`sh`). Written 2026-12-10 by Qwen Code from
[specs](../planner.md); nothing here has run a model as the planner.

1. `fabricated issue 1` reads the issue through `Forge::issue` (GitHub: `gh
   issue view --json number,title,body,labels`), writes
   `<state_root>/issues/1.md` and emits `issue.fetched`.
2. A lane with `stage = "planner"` routed from `issue.fetched` runs
   `[planner] command` (prompt on stdin, spec on stdout), lints the output with
   the same rules as `fabricated lint`, and on findings runs it again with the
   previous output and the findings (up to `max_attempts`, default 2).
3. Pass: the spec is saved under `[specs] dir` and `spec.saved` is announced;
   the spec-lint lane takes it from there. Failure: `spec.escalated`, nothing
   written. An existing spec file is never overwritten.

Not shown: a real model writing the spec, `gh issue view` against a real
repository, whether the ticket that `fabricated issue` now opens (tested with the fake `gh`) is
what a real run wants,
and what handles `spec.escalated` (route it to the operator lane).
