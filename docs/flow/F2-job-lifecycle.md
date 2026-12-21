# Flow scenario F2: queue, claim, finish, claim the next

**Feature:** daemon core, follow-on (taking jobs off a lane). **Test:**
[`crates/fabricate-daemon/tests/flow_job_lifecycle.rs`](../../crates/fabricate-daemon/tests/flow_job_lifecycle.rs).
**Run:** `cargo test -p fabricate-daemon --test flow_job_lifecycle`.

It drives the real `fabricated` binary against a factory with a `coder`
lane (1 slot) and a `ci` lane (2 slots).

## The chain of events

```
spec.saved                routed to a lane, queued          (external event)
  -> job.queued           a job is waiting on the lane      (raised by the dispatcher)
       -> job.claimed     a free slot took the oldest job   (raised by the scheduler)
job.finished              a worker reports the job ended    (fabricated finish ...)
  -> frees the slot, records the result, claims the next job -> job.claimed
```

Every step starts because a previous one happened. There is no timer or
poll: a slot is handed over when `job.finished` arrives, a claim is made
when `job.queued` arrives, and a restart is itself an event that wakes
lanes with waiting jobs (`reconcile`).

`job.queued`, `job.claimed` and `job.finished` belong to the scheduler.
They are never routed to lanes, even by a catch-all route.

## Cases

| Case | What it shows |
|---|---|
| `f2_queue_claim_finish_next` | A and B queued on a 1-slot lane: A takes slot 0, B waits. `finish` alone changes nothing; handling it frees the slot and claims B. B finishing as `failed` is recorded as failed. |
| `f2_a_two_slot_lane_runs_two_jobs_and_refills_the_slot_that_freed` | 3 jobs on a 2-slot lane: two run on slots 0 and 1, one waits. Finishing the slot-0 job hands slot 0 to the third. |
| `f2_finishing_a_job_that_is_not_running_is_rejected` | A finish for an unknown job goes to `inbox/rejected/` with a reason and touches nothing. |
| `f2_a_running_daemon_claims_and_hands_over_on_events_alone` | With `fabricated run` up, queueing claims and `finish` hands over, driven only by filesystem events. |
| `f2_a_restart_wakes_jobs_left_waiting` | A job left queued (no `job.queued` to wake it) is claimed when the daemon starts. Fails if `reconcile` is removed. |

## State it writes

- `state/lanes/<lane>.json`: `queued` jobs and `running` jobs (each with its `slot`).
- `state/finished/<lane>/<event_id>.json`: the durable record of a finished job and its `ok` / `failed` status.
- `inbox/processed/`: the whole chain, as an audit trail.

## What is not here yet

Nothing runs the job. A worker watches for `job.claimed`, does the
work, then calls `fabricated finish`. A crashed worker is not detected by
elapsed time (that would be a timer); the watchdog that flags a job running
far too long is an external check and comes later. Only one process should
write lane state at a time: run `fabricated run`, and use `emit`, `finish`
and `state` alongside it; do not run `drain` while a daemon is up.
