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

## 2026-12-03: "text file busy" in fake-tool test fixtures

The probe tests build fake `git`, `cp` and `git-coworktree` scripts. Tests run
on several threads, and a `fork` elsewhere while a script is still open for
writing leaves a child holding that handle until it execs, so running the
script fails with "text file busy". This is a test-fixture race, not a product
bug. The shared `script()` helper (`tests/common/mod.rs`) now runs each script
once before returning it, retrying while that is the error.

| Fixture | Runs (8 workers in parallel) | Failures |
|---|---|---|
| Old fixture, recreated | 200 | **22** |
| Fixed fixture (`probe_backend`, 20 tests) | 200 | **0** |

## 2026-12-03: ticket worktrees and probes under load (F4)

After the ticket-worktree work landed, both suites were repeated on the
final product code at `f9feee1` (8 workers × 25 = 200). The daemon suite
now includes F4 as well as F1–F3. The core suite covers the probes, both
worktree backends, and the ticket-open cases (including the fake-tool
fixtures fixed earlier the same day).

| Suite | Commit | Runs (8 workers in parallel) | Failures |
|---|---|---|---|
| Whole daemon suite (F1, F2, F3, F4) | `f9feee1` | 200 | **0** |
| Whole core suite (`STRESS_PKG=fabricate-core`) | `f9feee1` | 200 | **0** |

## 2026-12-03: ticket close under load (F5)

After ticket-close landed, both suites were repeated on `185561f`
(8 workers × 25 = 200). The daemon suite now includes F5 as well as F1–F4.

| Suite | Commit | Runs (8 workers in parallel) | Failures |
|---|---|---|---|
| Whole daemon suite (F1–F5) | `185561f` | 200 | **0** |
| Whole core suite (`STRESS_PKG=fabricate-core`) | `185561f` | 200 | **0** |

## 2026-12-03: specs, plans and grill under load (F6)

After specs, plans and grill landed, both suites were repeated on `d149a98`
(8 workers × 25 = 200). The daemon suite now includes F6 (spec → plan →
grill, with a fake reviewer process per round) as well as F1–F5. The core
suite includes the spec lint, grill and stage tests.

| Suite | Commit | Runs (8 workers in parallel) | Failures |
|---|---|---|---|
| Whole daemon suite (F1–F6) | `d149a98` | 200 | **0** |
| Whole core suite (`STRESS_PKG=fabricate-core`) | `d149a98` | 200 | **0** |

## 2026-12-03: workers and the coder harness under load (F7)

After the workers and coder harness landed, both suites were repeated on
`fc95ab9` (8 workers × 25 = 200), each twice. The daemon suite now includes
F7 (the daemon plus `work` processes for three lanes, a fake reviewer and a
fake coder, real git worktrees, and a coder held on a FIFO) as well as F1–F6,
which now also run their stages in worker processes. The core suite includes
the work-queue and coder-harness tests.

| Suite | Commit | Runs (8 workers in parallel) | Failures |
|---|---|---|---|
| Whole daemon suite (F1–F7) | `fc95ab9` | 200, twice | **0**, **0** |
| Whole core suite (`STRESS_PKG=fabricate-core`) | `fc95ab9` | 200, twice | **0**, **0** |

## 2026-12-03: merge hooks and the forge adapter under load (F8)

After the merge hooks landed, both suites were repeated on `c2528b6`
(8 workers × 25 = 200). The daemon suite now includes F8 (daemon plus
`grill`, `coder` and `merge` workers, real git, a local bare remote, a fake
`gh`) as well as F1–F7. The core suite includes the forge adapter and merge
tests.

| Suite | Commit | Runs (8 workers in parallel) | Failures |
|---|---|---|---|
| Whole daemon suite (F1–F8) | `c2528b6` | 200 | **0** |
| Whole core suite (`STRESS_PKG=fabricate-core`) | `c2528b6` | 200 | **0** |

## 2026-12-03: the readiness gate under load (F9)

After repo readiness landed, both suites were repeated on `7cd32f0`
(8 workers × 25 = 200). The daemon suite now includes F9 (scaffold, audit,
gate; a `readiness` worker; real git and fixture repos) as well as F1–F8.
The core suite includes the readiness and scaffold tests, which build and
test fixture projects (Python, and one Rust crate with `cargo clippy` and
`cargo test`), so it is the slowest suite: about 3 minutes for 200 runs.

| Suite | Commit | Runs (8 workers in parallel) | Failures |
|---|---|---|---|
| Whole daemon suite (F1–F9) | `7cd32f0` | 200 | **0** |
| Whole core suite (`STRESS_PKG=fabricate-core`) | `7cd32f0` | 200 | **0** |

## 2026-12-03: the hardware wizard under load (F10)

After the CLI wizard landed, both suites were repeated on `f59d42c`
(8 workers × 25 = 200). The daemon suite now includes F10 (`fabricated
wizard`, and the daemon plus a `work wizard` process; real git, scratch
repos, a canary through the coder harness and merge hooks into a local bare
remote) as well as F1–F9. The core suite includes the hardware and wizard
tests, whose benchmarks run on small workloads there.

| Suite | Commit | Runs (8 workers in parallel) | Failures |
|---|---|---|---|
| Whole daemon suite (F1–F10) | `f59d42c` | 200 | **0** |
| Whole core suite (`STRESS_PKG=fabricate-core`) | `f59d42c` | 200 | **0** |

## 2026-12-03: gates and System 1 under load (F11)

After the gate stage and System 1 adapter landed, both suites were repeated
on `77db0ce` (8 workers × 25 = 200), in a separate worktree of that commit. The
daemon suite now includes F11 (the daemon plus `coder`, `gate` and `merge`
workers, real git, a local bare remote, a fake `gh`, the rule-based and
command System 1 adapters, and `fabricated resolve`) as well as F1–F10. The
core suite includes the gate, System 1 and coder (`gate.failed`) tests.

| Suite | Commit | Runs (8 workers in parallel) | Failures |
|---|---|---|---|
| Whole daemon suite (F1–F11) | `77db0ce` | 200 | **0** |
| Whole core suite (`STRESS_PKG=fabricate-core`) | `77db0ce` | 200 | **0** |

## 2026-12-03: recipes under load (F12)

After the recipe harness landed, both suites were repeated on `d98888c`
(8 workers × 25 = 200), in a separate worktree of that commit. The daemon
suite now includes F12 (`fabricated recipe check`, `run` and `verify` on a
copy of the shipped example, a tampered report, a failing recipe, a failed
pin, and the daemon plus a `work recipe` process) as well as F1–F11. The core
suite includes the recipe, SHA-256 and version-requirement tests.

| Suite | Commit | Runs (8 workers in parallel) | Failures |
|---|---|---|---|
| Whole daemon suite (F1–F12) | `d98888c` | 200 | **0** |
| Whole core suite (`STRESS_PKG=fabricate-core`) | `d98888c` | 200 | **0** |

## 2026-12-03: the Plant Manager under load (F13)

After the Plant Manager stage and the recipe scratch fix landed, both suites
were repeated on `2568107` (8 workers × 25 = 200), in a separate worktree of
that commit. The daemon suite now includes F13 (the daemon plus `coder`,
`gate`, `merge` and `plant-manager` workers, real git, a local bare remote, a
fake `gh`, `fabricated pm brief` and `pm decide`, a revise round trip) as well
as F1–F12. The core suite includes the plant-manager tests, the coder's
`pm.revise`, and the recipe run that leaves a live factory's machine profile
alone.

| Suite | Commit | Runs (8 workers in parallel) | Failures |
|---|---|---|---|
| Whole daemon suite (F1–F13) | `2568107` | 200 | **0** |
| Whole core suite (`STRESS_PKG=fabricate-core`) | `2568107` | 200 | **0** |

## 2026-12-03: the outside watchdog under load (F14)

After the watchdog landed (the `fabricate-watchdog` crate, claim records on
active orders, `fabricated watchdog`) and `pm brief --shareable`, the suites
were repeated on `cca3fe3` (8 workers × 25 = 200), in a separate worktree of
that commit. The daemon suite now includes F14 (a worker killed mid-order by
its own coder, then found, reported, requeued and finished by a new worker;
a slow worker that is reported and left alone) as well as F1–F13. The core
suite includes the process-identity and claim tests; the watchdog crate's
tests (dead and reused pids, requeue rules, announce-once, the single-run
lock) were stressed on their own.

| Suite | Commit | Runs (8 workers in parallel) | Failures |
|---|---|---|---|
| Whole daemon suite (F1–F14) | `cca3fe3` | 200 | **0** |
| Whole core suite (`STRESS_PKG=fabricate-core`) | `cca3fe3` | 200 | **0** |
| Watchdog crate (`STRESS_PKG=fabricate-watchdog`) | `cca3fe3` | 200 | **0** |

One flake was found and fixed while writing it: a test thread that forks (to
make a process to kill) briefly holds a copy of another test thread's open
watchdog lock, so the lock looked taken. Real runs are single threaded; the
watchdog tests now take turns around the fork.

## 2026-12-03: unserved lanes, the quickstart and path resolution under load (F14, F15)

After the watchdog learned to report lanes with orders waiting and no worker
running (workers now register while they run), the quickstart landed (F15),
and a relative or default `--config` was fixed to give absolute paths, the
suites were repeated on `0baaf96` (8 workers × 25 = 200), in a separate
worktree of that commit. The daemon suite now includes F15 (`scripts/quickstart.sh`
twice, one pass at a time and with the daemon and a worker per lane running,
and the check that every command on the page is a line of the script) and the
new F14 cases. The core suite includes worker registration and tool-path
resolution; the watchdog crate includes the unserved-lane cases.

| Suite | Commit | Runs (8 workers in parallel) | Failures |
|---|---|---|---|
| Whole daemon suite (F1–F15) | `0baaf96` | 200 | **0** |
| Whole core suite (`STRESS_PKG=fabricate-core`) | `0baaf96` | 200 | **0** |
| Watchdog crate (`STRESS_PKG=fabricate-watchdog`) | `0baaf96` | 200 | **0** |

The quickstart's live case polls for the review with a short sleep. That is
the checking script waiting to look, not the factory (the no-timers scan covers
`src/` of the crates, not scripts).
