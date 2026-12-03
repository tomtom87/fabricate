# Flow scenario F3: one writer of lane state

**Test:** [`crates/fabricate-daemon/tests/flow_single_writer.rs`](../../crates/fabricate-daemon/tests/flow_single_writer.rs).
**Run:** `cargo test -p fabricate-daemon --test flow_single_writer`.

## The rule, and how it is enforced

Only one process may write lane state (`state/lanes/`, `state/finished/`).
The writer holds an exclusive OS file lock on `<state_root>/state/writer.lock`
(`fabricate_core::lock::WriterLock`), taken when `LaneStore::open` runs.

- `fabricated run` and `fabricated drain` open the writer. A second one is
  **refused at once**, with the holder's pid in the message. It never waits.
- The OS releases the lock when the process exits, even on `kill -9`. There is
  no lock file to clean up and nothing that expires on a timer.
- `emit` and `finish` only add a file to the inbox by atomic rename, and
  `state` only reads lane files, which are replaced atomically. None of them
  takes the lock, and they are safe next to a running daemon.
- `state` uses `LaneReader`, which takes no lock, writes nothing, and shows a
  lane with no file yet as empty. A type split, not a convention: a reader has
  no write methods.

## Cases (real processes)

| Case | Shows |
|---|---|
| `f3_a_second_daemon_is_refused_and_names_the_holder` | `run` while a daemon runs fails with "already being written" and the daemon's pid |
| `f3_drain_is_refused_while_a_daemon_runs_and_does_not_block` | `drain` fails at once; the harness fails the test if it blocks |
| `f3_a_killed_daemon_leaves_no_stale_lock` | after `SIGKILL`, `drain` and a new daemon both start |
| `f3_state_is_read_only_and_creates_nothing` | `state` on a fresh root creates no files |
| `f3_concurrent_emit_state_and_finish_are_safe_alongside_the_daemon` | 8 parallel emitter processes (40 events) and 4 `state` reader loops against one daemon: every `state` is valid JSON; all 40 events are routed exactly once; then 40 separate `finish` processes each hand the slot to the next job; 40 finished records |

Job order inside a lane is the order the daemon handled events, which for
concurrent emitters is arrival order, not event-id order. The test checks that
nothing is lost or doubled, not an order across concurrent emitters.
