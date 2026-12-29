# The outside watchdog

The factory core is event-driven and has no timers (RULES §1), so nothing
inside it can notice that a worker died holding an order, or that a build or
reviewer has been running for hours: no event ever arrives. RULES §1 allows
one time-based thing here: **a watchdog outside the core that flags jobs which
have run far too long**. This is it.

```text
fabricated --config fabricate.toml watchdog [--requeue] [--max-age SECS]
```

It is **one check, then exit**. It is meant to be run by something external
(a systemd timer, a cron line, a monitoring agent's health check). Nothing in
the dispatcher or the workers starts it, waits for it, or reads its clock.
The code is its own crate, `fabricate-watchdog`, for that reason.

## What it finds

For every order in `state/work/<lane>/active/`:

| Reason | Meaning |
|---|---|
| `worker-dead` | The order's claim record names a worker process, and that process is gone. |
| `too-long` | The order has been active longer than the threshold (`--max-age`, else `[watchdog] max_active_secs`, default 7200 seconds; `0` turns the check off). |

A dead worker that also overran gets both reasons.

**Unserved lanes.** The other half: orders sitting in `pending/` with no worker
running for the lane at all (nobody started `fabricated work <lane>`, or it
crashed and nothing restarted it). A worker registers while it runs
(`state/work/<lane>/workers/<pid>.json`, removed on a clean stop), and the
watchdog checks the recorded process the same way as for a claim. A lane is
reported as `unserved` when its oldest pending order has waited longer than the
grace period (`--pending-grace`, else `[watchdog] pending_grace_secs`, default
300 seconds; `0` turns it off) and no registered worker is running. A worker
whose start time was not recorded counts as running: the watchdog does not
call a lane unattended on a guess. The report gives the lane, how many orders
wait, the oldest age, their kinds, and how many workers are on record and
running. **Report only**: the watchdog starts nothing, so there is no flag that
acts on this; a requeued order that lands in a lane with no worker shows up in
the same run. It is announced once per lane, like the rest, and it makes the
exit status non-zero.

**How a dead worker is told from a live one.** When a worker wins an order it
writes `active/<event_id>.claim` with its pid **and that process's start time**
(`/proc/<pid>/stat` on Linux, `ps -o lstart` elsewhere). The watchdog asks the
OS about that pid: no such process, or one with a different start time (the pid
was reused by something else), is `gone`. A live pid with no recorded start
time is `unknown`, and is never treated as dead. An order with no claim record
(taken by an older worker, or by one that died between the rename and the
record) is never called dead either; it can still be `too-long`. The claim
file's modification time is when the order was taken, and the age is measured
from it, so the core never reads a clock for this.

## What it does about it

- **Report.** Always: `state/watchdog/report.json` (`fabricate.watchdog.v1`:
  when it checked, the threshold, how many orders were active, and for each
  stuck one its lane, event id, kind, stage, ticket or plan, reasons, age,
  worker pid and `alive`/`gone`/`unknown`, and whether it was requeued), and
  one JSON line per stuck order on stdout. `fabricated state` shows the report.
- **Announce.** `watchdog.stuck` (count, requeued, the stuck orders), routed by
  config like any event. It is announced when there is a **new** problem or
  something was requeued, not on every run, so a health check that runs every
  minute does not flood the inbox with the same problem. The report still lists
  everything every time.
- **Requeue, only with `--requeue`, only for a proven-dead worker.** The order
  moves from `active/` back to `pending/` and its claim is dropped; a live
  `fabricated work <lane>` takes it again. Its job is still running in its lane
  slot, so it finishes when the order does and the slot frees as usual. It does
  nothing if the order was finished meanwhile (a report in `done/`).
- **It never kills a process.** Never requeues an order whose worker is alive
  or unknown, however long it has run: a slow worker is reported and left to
  finish. What to do about a hung one is the operator's call; the report gives
  the pid.

The exit status is non-zero while anything stuck remains unrequeued, so the
health check can alert on it, and zero when the check was clean or everything
found was requeued.

A requeued order runs again from the start. A stage that already recorded
the attempt before the worker died (the coder, the gate and the Plant Manager
refuse a replayed event id) finishes that second run failed with a "replay"
reason, which frees the slot; look at `fabricated state` for the ticket then.

## Running it

systemd:

```ini
# /etc/systemd/system/fabricate-watchdog.service
[Service]
Type=oneshot
ExecStart=/usr/local/bin/fabricated --config /srv/factory/fabricate.toml watchdog --requeue
# /etc/systemd/system/fabricate-watchdog.timer
[Timer]
OnCalendar=*:0/5
[Install]
WantedBy=timers.target
```

or cron: `*/5 * * * * fabricated --config /srv/factory/fabricate.toml watchdog`.
A non-zero exit shows up in the unit's status or the cron mail.

```toml
[watchdog]
max_active_secs = 7200     # 0 = only look for dead workers
pending_grace_secs = 300   # 0 = do not look for unserved lanes
```

Route `watchdog.stuck` to a lane (for example an `operator` lane, which has no
`stage` and only holds the job) to see it in `fabricated state`. If no route
matches it, the dispatcher falls back to a lane named `operator` with no
`stage` when the config defines one: the event is enqueued there and
announced `job.queued` like any routed event, then archived as processed.
An explicit route or a glob (such as `watchdog.*` or `*`) always wins over
the fallback. With no such operator lane, or one that has a `stage`, the
event is rejected as before with a "no route" reason.

## Not built

- Failing an order outright (`job.finished` failed) instead of requeueing.
  `fabricated finish` does that by hand.
- Starting a worker for an unserved lane. That is a supervisor's job
  (systemd, a process manager), not the watchdog's.
- Jobs running in a lane with no stage (nothing to watch but the job itself).
- Windows: process start times come from `/proc` or `ps`.

Tests: `crates/fabricate-core/tests/procinfo.rs`,
`crates/fabricate-watchdog/tests/watchdog.rs`, and the flow scenario
[F14](flow/F14-watchdog.md).
