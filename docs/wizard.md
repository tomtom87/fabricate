# The hardware wizard

The wizard answers three questions about a machine before the factory runs on
it: **what is it** (CPU, RAM, disk, GPU, and a tier), **will coworktree save
space here**, and **does the factory run stably on it** (a flow check and a
canary, as a pass or fail report). This page describes the CLI
(`fabricated wizard`). The desktop app also has a Wizard tab (hardware
probe, onboard a repo, readiness check, network probe); see [gui.md](gui.md).

![Wizard tab of the Fabricate desktop app after a hardware probe: the summary line and tables of tier, CPU, RAM, disk, GPU, filesystem, backend, LAN interfaces and detected tools](assets/screen-wizard.png)

*The desktop Wizard tab after running the hardware probe.*

It is event driven (RULES.md §1) and runs as a worker stage, like the others
([workers.md](workers.md)):

```text
wizard.requested  ->  wizard lane  ->  wizard.profiled  ->  wizard lane  ->  wizard.verified
   (profile)                             (verify)
```

```toml
[wizard]                       # every key optional; these are the defaults
cpu_work_millions = 200        # integer operations per thread, in millions
ram_buffer_mb = 256            # buffer copied for the RAM benchmark
disk_bench_mb = 256            # file written and read back
small_files = 2000             # small files created, read and removed
flow_runs = 5                  # repeats of the built-in flow check
canary = true
# flow_commands = [["cargo", "test", "-p", "fabricate-daemon", "--test", "flow_tickets"]]
# flow_dir = "/path/to/a/fabricate/checkout"
require_verified = false       # true: autonomy also waits for a passing report

[[lanes]]
name = "wizard"
slots = 1
stage = "wizard"

[[routes]]
kind = "wizard.requested"
lane = "wizard"

[[routes]]
kind = "wizard.profiled"
lane = "wizard"

[[routes]]
kind = "wizard.verified"       # tell the operator
lane = "operator"
```

Run it by hand with `fabricated --config fabricate.toml wizard`: it emits
`wizard.requested`, lets the dispatcher and the wizard worker take it through
both stages, prints each, then a summary line, and **exits non-zero when the
report is a fail**. It takes the writer lock like `drain`; next to a running
daemon, `emit wizard.requested` and run `work wizard` instead. Nothing waits
on a clock: the loop ends when the worker has nothing left.

## 1. Profile (`wizard.profiled`)

| Part | What is measured | How |
|---|---|---|
| CPU | model, logical and physical cores; integer work on one thread, then on every core | a fixed amount of work, timed |
| RAM | total and available; copy speed over a buffer | four passes over `ram_buffer_mb`, timed |
| Disk | free and total space; sequential write (flushed) and read; small-file create/read/remove | on the disk the worktrees live on, under `<worktrees root>/.wizard-*`, removed afterwards |
| GPU | detected, not benchmarked | `nvidia-smi` (NVIDIA), `system_profiler` (macOS); `lspci` adapters are named but not counted |

Durations come from the one stopwatch in `bench.rs` (the single exception to
the no-timers guard, kept narrow). Speeds are reported in MB/s or million
operations per second; none of them sets the tier.

**GPU.** If a GPU is found, the report lists each device with its memory and
driver and says `benchmarked: false`: there is no compute stack to run a GPU
benchmark on yet, and the wizard does not invent a number. If none is found
it says so (`no GPU detected ...`), and names any display adapter `lspci`
sees but no GPU runtime reports.

**Disk read** straight after the write mostly comes from the page cache, so it
is an upper bound, not the device's read speed. Write is flushed with
`fsync` before the clock stops.

The result is written to `state/machine.json` **beside** the git and
copy-on-write probe (`git_version`, `fs_type`, `reflink`, `backend`, ...),
under `hardware` and `tier`. `machine.json` has its own lock: the wizard runs
outside the dispatcher's writer lock, and a daemon restart re-probes git and
keeps the `hardware` and `tier` it finds there.

### Tier (documented defaults, not measured)

The tier comes from **capacity**, against thresholds that are Fabricate
defaults. They are labelled as defaults in every report (`basis`), because
nothing has been measured to justify them. The best tier whose needs are all
met wins; the report says what held the next one back.

| Tier | GPUs | VRAM (best GPU) | RAM | Cores | Suggested coder / grill slots | Local model class |
|---|---|---|---|---|---|---|
| `multi-gpu` (3) | 2+ | 16 GiB | 64 GiB | 16 | 4 / 2 | large (70B class, quantised) |
| `workstation` (2) | 1+ | 16 GiB | 32 GiB | 8 | 2 / 1 | medium (14B to 32B) |
| `homelab` (1) | 1+ | 8 GiB | 16 GiB | 4 | 1 / 1 | small (up to about 8B) |
| `cpu-only` (0) | | | | | 1 / 1 | none: use a hosted model |

An Apple GPU shares system memory, so half of RAM is assumed to be available
to it (also a default).

Warnings, by default thresholds: under 20 GiB free where tickets are worked,
disk write under 50 MB/s, under 4 GiB of memory available.

### Coworktree

The payload and the report carry `coworktree: {applies, backend, message}`,
from the same probe the dispatcher uses to pick a backend ([F4](flow/F4-ticket-worktree.md)).
`applies: true` means tickets get copy-on-write worktrees here; otherwise the
message gives the first reason it does not (git too old, no reflinks, a
different filesystem from the checkout, `git-coworktree` not installed, or
configured plain), with the git version, filesystem and reflink result.

## 2. Verify (`wizard.verified`)

Both checks run in a **scratch factory** (its own state root, checkout and
bare remote) under the worktrees root, so copy-on-write applies exactly as for
real tickets and nothing real is touched. They use the machine's real backend,
git and tools.

**Flow check.** The built-in scenario (a ticket lifecycle: open two tickets,
separate worktrees, an edit in one not seen in the other, a replayed open
changing nothing, close both) is repeated `flow_runs` times. Any failure fails
the report with the first failure's reason. In a source checkout, set
`flow_commands` to run the real F-scenarios as well (each a program and
arguments, run in `flow_dir`; output tail kept). An installed binary has no
cargo tests, which is why the built-in scenario exists.

**Canary.** One scratch ticket (`open-ticket`), coded by a scripted coder test
first through the coder harness (`code-test-first`), through the merge hooks
into a local bare remote (`merge-hooks`), opened as a pull request on a
**dry-run forge** that opens nothing (`pull-request`), and closed
(`close-ticket`). `canary = false` skips it, and the report says it was
skipped.

The report is `state/wizard/report.json` (`latest` and a `history` of the last
20, each a pass or fail with `reasons`, the tier and the coworktree advice) and
is in `fabricated state` under `wizard`. A run that fails stays in the
history; a later pass does not erase it.

## Gating (optional)

By default the wizard advises and gates nothing. With `[wizard]
require_verified = true`, the coder and merge stages also wait for a passing
report, as they do for the readiness audit ([readiness.md](readiness.md)); the
reason shows in `fabricated state` under `autonomy`.

## Not built

- Any tuning of lane slots from the tier: the tier only suggests.
- A GPU benchmark; AMD and Intel GPUs on Linux (named by `lspci`, not counted).
- Windows hardware detection (the benchmarks run, the OS-level numbers do not).
- Measured tier thresholds. They are defaults until there is data.

## Evidence: one real run (2026-12-03)

A release build of `fabricated wizard` on the development box (a cloud VM,
default benchmark sizes, no GPU), with the repo's own F1, F2, F4 and F5
scenarios as `flow_commands`: **pass**, in about 2.6 seconds end to end.

| | |
|---|---|
| CPU | 8 logical (8 physical) Xeon cores; one thread 655 Mops/s, all threads 4907 Mops/s |
| RAM | 16 GB total, 13 GB available; copy 1602 MB/s over a 256 MB buffer |
| Disk | ext4, 120 of 127 GB free; write 795 MB/s (fsynced), read 4413 MB/s (page cache), 58 823 small files/s |
| GPU | `no GPU detected (nvidia-smi and system_profiler found none)` |
| Tier | `cpu-only` (no GPU; the 15 GiB of RAM is also under `homelab`'s default 16 GiB) |
| Coworktree | savings do not apply: the filesystem does not support reflinks (`cp` cannot clone), so plain `git worktree add` |
| Flow check | 5 of 5 built-in runs passed; the 4 real F-scenarios passed |
| Canary | 5 of 5 steps passed (open, code test first, merge hooks, dry-run pull request, close) |

These are one machine's numbers, not limits.
