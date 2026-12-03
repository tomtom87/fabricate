# Flow stability evidence

Flow scenarios drive real processes, so a race in a test or in the product
shows up as a rare failure. `scripts/stress-flow.sh [runs] [workers] [filter]`
repeats the daemon flow suites in parallel (default 25 runs x 8 workers = 200).

## 2026-12-03: the F2 live-daemon flake

One run of `f2_a_running_daemon_claims_and_hands_over_on_events_alone` failed
once during a full check. The cause was in the test: it asserted "A running,
B queued" as soon as A's claim printed, but the daemon might not yet have
routed B. The test now waits until both lines have been seen, in any order.

| Test | Runs (8 workers in parallel) | Failures |
|---|---|---|
| Pre-fix version of that test, recreated | 200 | **11** |
| Fixed F2 live case | 200 | **0** |
| Whole daemon suite (F1, F2, F3), commit `d62954e` | 200 | **0** |

The pre-fix test was recreated in a temporary file and deleted after the run;
the failing count shows the race was real and the fix removes it.
