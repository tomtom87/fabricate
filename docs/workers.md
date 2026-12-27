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

1. **Land** (merge-blocking) — a `Land` mode record. It gates a land, so
   it is scheduled first, oldest `request_id` first, on the lowest free
   slot — a non-reserved slot when one is free, otherwise a reserved
   slot.
2. **Agent check** — a `Check` mode record with a job outside the
   background list. It is scheduled next, oldest first, on a free
   non-reserved slot, only while no land record is still waiting.
3. **Background** — a `Check` mode record whose jobs are all in the
   background list. It is scheduled last, oldest first, on a free
   non-reserved slot, only while no land and no agent-check record is
   still waiting.

The background list is `[qa] background` when non-empty, else
`impact, testgen, fuzz, deps, eval, browser, grinder`. A request whose
jobs include `ci` is never background.

**Background stays out of the lane queue.** `qa::submit` classifies a
request against the default background list (it has no config) and writes
the queued record of a background-class request without emitting an inbox
event, so it never enters the lane queue; the scheduler starts it when a
non-reserved slot is free.

**Slot budget and the reserved land slot.** The records are scheduled
over the `[qa] slots` budget: a fixed `slots = N`, or `slots = "auto"`,
which takes the machine tier's `coder_slots` from
`<state_root>/state/machine.json` when the wizard recorded a tier, else
the qa lane's `slots` (from `<state_root>/state/lanes/<lane>.json` when
the lane file is recorded, else the configured lane), else 1. The budget
is capped by the qa lane's slots and never below 1. `[qa]
reserve_land_slots` (default 1) slots are held for land: the highest slot
indices (`budget - reserved .. budget`); the rest are non-reserved
(`0 .. budget - reserved`). Agent checks and background runs take
non-reserved slots only.

**Dedup.** A queued record whose key — `(ref, patch, jobs sorted)` —
equals that of a running record, or of an earlier queued record (lowest
`request_id`), gets `shared_with` set to that record's `request_id` and
is never started separately: the duplicates share one run and one slot.

**The records are the schedule.** There is no separate schedule file: a
started record is written with `state = "running"` and its `slot`, and a
running record occupies that slot. The scheduler runs under the
`state/qa` edit lock, so the records are always consistent. A freed slot
is picked up on the next qa-stage claim: every `land.requested` /
`qa.requested` claim re-runs the scheduler over all records on disk,
which starts any queued record (including a held background record) whose
slot is now free. No timers, no polling (docs/RULES.md §1, §5).

**CI auto-detect.** `qa::propose_checks(root, cfg)` proposes
`[[qa.checks]]` from readiness detection and never overwrites the
operator's config: when `cfg.qa.checks` is non-empty it returns those
checks unchanged (same names, commands, order); otherwise, per detected
language, Rust gets `fmt` (`cargo fmt --all --check`, only with a
`rustfmt.toml` or `.rustfmt.toml`) and `clippy` (the clippy argv
`readiness::defaults` uses, only with a `clippy.toml`, `.clippy.toml` or
`[lints` in `Cargo.toml`), then `test` with the detected test command;
Go, Node and Python get `test` with the detected test command, plus
`lint` when a lint command was detected; anything else (including a
Makefile-only repo) gets none. Each proposed check carries only `name`
and `command` (`results` and `format` unset), and the function is pure:
it reads the repo and writes nothing.

The announcements: for `land.requested`, `land.queued` with at least
`request_id` (plus `slot` when that record is running, and
`shared_with` when it was deduplicated); for `qa.requested`,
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
reserved land slot, the request path, and CI auto-detect of
`[[qa.checks]]`),
`crates/fabricate-core/tests/worker.rs` (handoff, exclusive claims,
replays, a slow reviewer does not block routing), the flow scenarios
[F6](flow/F6-spec-plan-grill.md) and [F7](flow/F7-coder-hooks.md).
