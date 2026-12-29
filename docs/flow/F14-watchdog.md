# Flow scenario F14: the outside watchdog

**Test:** [`crates/fabricate-daemon/tests/flow_watchdog.rs`](../../crates/fabricate-daemon/tests/flow_watchdog.rs).
**Run:** `cargo test -p fabricate-daemon --test flow_watchdog`.

Real `fabricated` processes and real git. A worker really dies mid-order:
the fake coder sends `kill -9` to its own parent, the `work coder` process.
Design: [docs/watchdog.md](../watchdog.md).

| Case | Shows |
|---|---|
| `f14_a_worker_that_dies_mid_order_is_found_and_its_order_requeued` | the killed worker leaves the order in `active/`; `fabricated watchdog` reports `worker-dead` (worker `gone`, plan named), leaves the order alone, exits non-zero, writes `state/watchdog/report.json` and shows it in `state`; a second run is still reported but not announced again (one `watchdog.stuck`), and the daemon routes the announcement; `--requeue` moves the order to `pending/` and exits zero; a new worker finishes it (`code.done`), the slot is free, and the next check is clean |
| `f14_a_slow_worker_is_reported_but_never_requeued_or_killed` | a live worker blocked in its coder past `--max-age 1` is `too-long` with the worker `alive`; `--requeue` does not touch it, its pid is still alive afterwards, and when the coder is released it finishes normally (`code.done`) |
| `f14_orders_waiting_with_no_worker_running_are_reported_and_a_worker_clears_it` | a queued order with no worker is fine inside the grace and `unserved` after it (lane, count, kinds, no worker running), exit non-zero, announced once, shown in `state`, left untouched; `--pending-grace 0` turns it off; a `work --drain` takes the order and leaves no registration, and the next check is clean |
| `f14_a_running_worker_is_on_record_and_serves_its_lane` | `fabricated work coder` writes its pid and start time under `state/work/coder/workers/`; with it running the check is clean |
| `f14_a_healthy_factory_is_a_clean_check_and_the_threshold_is_configurable` | nothing active is a clean check (exit zero, no event); a bad `--max-age` is refused |
| `unrouted_watchdog_stuck_defaults_to_operator` and its siblings, in [`crates/fabricate-core/tests/dispatcher.rs`](../../crates/fabricate-core/tests/dispatcher.rs) | with no route for `watchdog.stuck`, the dispatcher falls back to a stageless `operator` lane: the event is enqueued there, announced `job.queued`, and archived processed; an explicit route or a glob (`watchdog.*`) still wins over the fallback, and without such a lane (or with a staged `operator` lane) `watchdog.stuck` is rejected as before, as are other unrouted kinds |

The slow-worker and unserved-lane cases each wait about two seconds in the test harness, past a
one second threshold; the watchdog itself, like every other part of the
factory, waits for nothing.

Not covered in a flow (covered in the tests of the crate): a reused pid, a
worker with no recorded start time, an order with no claim record, a dead
worker that also overran, the age check turned off, two watchdogs at once.
