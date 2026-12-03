# Workers

The dispatcher routes events and hands out lane slots. It never does the
work itself. A lane with a built-in `stage` (`spec-lint`, `grill`, `code`, `merge`, `readiness`, `wizard`, `gate`, `recipe`, `plant-manager`)
has its work done by **workers**: separate `fabricated work <lane>`
processes. A slow reviewer or coder holds only its own lane.

```
job.claimed ─► dispatcher writes state/work/<lane>/pending/<event_id>.json   (Dispatched)
                      │
worker (notify on pending/) ─ rename ─► active/<event_id>.json   (only one worker wins)
                      │  runs the stage in the checkout or the ticket's worktree
                      ├─► emits the result event (spec.linted, plan.approved, code.done, ...)
                      ├─► emits job.finished (ok, or failed if the stage could not run)
                      └─► done/<event_id>.json  (the report)
```

- **Driven by events, with no timers.** A worker arms a filesystem watch on
  its lane's `pending/` and only then drains it, so an order that lands in
  between is not missed. `--drain` does what is waiting and exits; the flow
  tests use it.
- **No writer lock.** A worker only adds inbox files and moves its own order
  files. The daemon stays the single writer of lane state; `job.finished`
  from the worker is what frees the slot.
- **Exclusive claims.** Claiming is a rename, so two workers on one lane never
  take the same order. A replayed `job.claimed` is not queued twice.
- **Shared records take turns.** Two grills of one plan, or two coders on
  one ticket, serialise on an OS file lock (`state/plans/.<name>.lock`,
  `state/code/.<ticket>.lock`). The lock is dropped if a worker dies.
- **A crashed worker leaves its order `active`.** If a worker dies between
  claiming an order and finishing it, the order stays in `active/`, its job
  stays running in its lane slot, and nothing retries it: the core has no
  timers and does not poll. `fabricated state` shows `pending`, `active` and
  `done` per staged lane, so a stuck order is visible. Noticing it and
  re-queuing or failing it (an **outside watchdog**, RULES.md §1) is a later
  slice and is not built. Until then a person can move the file back to
  `pending/` or emit `job.finished` for it by hand (`fabricated finish`).

```sh
fabricated --config fabricate.toml run            # the dispatcher
fabricated --config fabricate.toml work grill     # one worker per staged lane, as many as you like
fabricated --config fabricate.toml work coder
```

Tests: `crates/fabricate-core/tests/worker.rs` (handoff, exclusive claims,
replays, a slow reviewer does not block routing), the flow scenarios
[F6](flow/F6-spec-plan-grill.md) and [F7](flow/F7-coder-hooks.md).
