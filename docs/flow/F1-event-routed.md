# Flow scenario F1: an event is emitted, routed, and observed as state

**Milestone:** M1 (daemon core). **Test:**
[`crates/fabricate-daemon/tests/flow_event_routed.rs`](../../crates/fabricate-daemon/tests/flow_event_routed.rs).
**Run:** `cargo test -p fabricate-daemon --test flow_event_routed`.

It drives the real `fabricated` binary against a throwaway factory with one
lane (`coder`) and one route (`spec.saved -> coder`).

| Case | Trigger | Handler | Effect checked |
|---|---|---|---|
| `f1_emit_drain_state` | `fabricated emit spec.saved` | `fabricated drain` | job for that event id in `state/lanes/coder.json`; event file in `inbox/processed/` |
| `f1_unroutable_event_is_rejected_and_queues_nothing` | `emit issue.opened` (no route) | `drain` | no job; file in `inbox/rejected/` with a reason |
| `f1_running_daemon_routes_on_the_filesystem_event` | an event emitted before start, then one while `fabricated run` is up | backlog drain at start, then the filesystem watcher | both jobs in emit order; the daemon prints `routed` for each |

The third case is the real wiring: nothing polls. The daemon reacts to the
filesystem event raised when `emit` renames the file into `inbox/events/`.
The test's 20-second bound on reading daemon output is a harness watchdog,
not part of the factory.

Every future incident in the event core adds a case here or a new
scenario file next to this one.
