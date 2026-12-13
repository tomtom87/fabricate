# Local metrics and the event log

Everything the factory sees is an event file under
`<state_root>/inbox/{events,processed,rejected}/`. Two read-only commands
summarise that audit trail. They are computed on request from the stored
events: they read files under the state root, write nothing, take no lock, use
no network and send no telemetry, and there are no timers, threads, polling or
caches (RULES §1). They are safe next to a running daemon, like `state`.

## `fabricated metrics [--since-ms MS]`

Prints one JSON object:

| Field | Meaning |
|---|---|
| `events` | events counted (pending and processed) |
| `rejected` | event files in `rejected/` |
| `first_ms`, `last_ms` | min / max `emitted_at_ms` of the counted events (null if none) |
| `kinds` | count per event kind |
| `lanes.<lane>` | `claimed`, `finished_ok`, `finished_failed` and `durations` (`count`, `total_ms`, `min_ms`, `max_ms`, `mean_ms`) |
| `gate` | `passed`, `failed` (from `gate.passed` / `gate.failed`) |
| `code` | `done`, `failed`, `rejected`, `escalated` (from `code.*`) |

`--since-ms` ignores events emitted before that time, including a claim, so
a later finish of it adds no duration. A lane duration is a `job.finished`
`emitted_at_ms` minus the `job.claimed` of the same lane and event id; a
finish with no counted claim adds none. `emitted_at_ms` is display-only, so
durations are for reading, not for decisions.

The same summary is available on the control socket as
`{"cmd":"metrics","since_ms":N}` (see [control.md](control.md)); it replies
`{"ok":true,"metrics":{...}}` and emits nothing.

## `fabricated log [--last N] [--kind K]`

Prints the last N events (default 20), oldest first, one JSON event per
line. `--kind` is an exact kind, or ends in `.*` for a prefix match that
includes the dot (`gate.*` matches `gate.passed`, not `gatex.y`). A bad flag
or a non-number value prints the usage text.

Code: `crates/fabricate-core/src/metrics.rs`, `Inbox::history` and
`Inbox::rejected_count` in `inbox.rs`; commands in
`crates/fabricate-daemon/src/main.rs`. Tests: `tests/metrics.rs`,
`flow_metrics.rs`.
