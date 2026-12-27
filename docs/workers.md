# Workers

The dispatcher routes events and hands out lane slots. It never does the
work itself. A lane with a built-in `stage` (`spec-lint`, `grill`, `code`, `merge`, `readiness`, `wizard`, `gate`, `recipe`, `plant-manager`, `qa`)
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
  stays running in its lane slot, and nothing in the core retries it: the core
  has no timers and does not poll. `fabricated state` shows `pending`,
  `active` and `done` per staged lane. Each active order has a claim record
  (`active/<event_id>.claim`: the worker's pid and process start time), and
  the **outside watchdog** (`fabricated watchdog`, run by an external health
  check) uses it to report a dead worker or an order running too long, and
  with `--requeue` to put a dead worker's order back. A running worker also
  registers under `workers/`, so the watchdog can report orders waiting in a
  lane nobody serves
  ([docs/watchdog.md](watchdog.md), [F14](flow/F14-watchdog.md)). By hand, a
  person can still move the file back to `pending/` or emit `job.finished`
  for it (`fabricated finish`).

```sh
fabricated --config fabricate.toml run            # the dispatcher
fabricated --config fabricate.toml work grill     # one worker per staged lane, as many as you like
fabricated --config fabricate.toml work coder
```

## The `qa` stage

The `qa` stage runs the QA scheduler. On a `land.requested` or a
`qa.requested` claimed on a lane with `stage = "qa"`, it reads the record
named by the event's `request_id` from
`<state_root>/state/qa/<request_id>.json`, re-runs the scheduler over
every queued record, and announces the result. It reads the state root,
not the repo checkout; in this slice it schedules — it does not run CI.

**Priority classes.** Each queued record is classified into one of three
classes, scheduled in this order:

1. **Land** — a `Land` mode record. It gates a land, so it is scheduled
   first and may take a reserved slot.
2. **Agent check** — a `Check` mode record with a job outside `[qa]
   background`. It is scheduled next, on a non-reserved slot.
3. **Background** — a `Check` mode record whose jobs are all in `[qa]
   background`. It is scheduled last, and stays out of the lane queue
   (held) while no non-reserved slot is free.

**Slot budget and the reserved land slot.** The runs are scheduled over
the `[qa] slots` budget (the qa lane's `slots` when `[qa] slots` is
`"auto"`), with `[qa] reserve_land_slots` (default 1) held for land. Land
takes the lowest free slot — a non-reserved slot when one is free,
otherwise a reserved slot. Agent checks and background runs take
non-reserved slots only.

**Dedup.** Identical `(ref, patch, jobs)` requests share one run (and one
slot).

The schedule (which run holds which slot) is recorded durably under
`<state_root>/state/qa/` so it is observable and survives a restart. A
freed slot is picked up on the next qa-stage claim: every `land.requested`
/ `qa.requested` claim re-runs the scheduler over all records on disk,
which starts any queued record (including a held background record) whose
slot is now free. No timers, no polling (docs/RULES.md §1, §5).

The announcements: for `land.requested`, `land.queued` with at least
`request_id` (plus `slot` when that record is running); for `qa.requested`,
`qa.started` with `request_id` and `slot` when that record (or the run it
shares) is running, otherwise `qa.deferred` with `request_id`, so the job
succeeds and the record stays queued. The operator routes the wake events
to the lane:

```toml
[qa]
enabled = true
slots = 3
background = ["fuzz"]
reserve_land_slots = 1

[[lanes]]
name = "qa"
slots = 3
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"
```

Tests: `crates/fabricate-core/tests/qa.rs` (the qa-stage scheduler: the
reserved land slot, and the request path),
`crates/fabricate-core/tests/worker.rs` (handoff, exclusive claims,
replays, a slow reviewer does not block routing), the flow scenarios
[F6](flow/F6-spec-plan-grill.md) and [F7](flow/F7-coder-hooks.md).
