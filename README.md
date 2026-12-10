# Fabricate

Software fabrication — your manufacturing plant for software.

Fabricate is a self-hosted **software factory**. It is a rock-solid headless
daemon in Rust, plus a beautiful cross-platform desktop app that you log into
to run and manage the plant. It is not a terminal-only or TUI-only product.

The factory bakes in engineering habits learned building a production pipeline
(Thicket): event-driven work, small specs, plans grilled by a fresh reviewer
before coding, git worktrees, test-first hooks, and a flow test as the
definition of done. Frontier tools you already subscribe to — Claude, Grok
Build, Codex, Gemini — slot in as an interactive **Plant Manager** review and
check-in layer, through each tool's official CLI. There are no forced
headless API-billing loops.

This repository is the start of that project: the plan, plus the first
working piece, the event-driven daemon core (M1).

## Start here

- [**Quickstart (no GUI)**](docs/quickstart.md): a fresh clone to a ticket with
  a review packet, using a scripted coder, reviewer and forge. Run it with
  `scripts/quickstart.sh`.
- [**What is proven, and what is not**](docs/proven.md): per milestone and
  flow, with the limits.
- [Milestone status](docs/PLAN.md#status-at-a-glance-2026-12-03).

## Status

- **M0 (plan and skeleton): done.** The agreed plan is in
  [docs/PLAN.md](docs/PLAN.md).
- **M1 (daemon core): built and passing locally.** There is a Rust
  workspace with an event-driven core and a headless daemon, `fabricated`.
  Jobs are queued, claimed into free lane slots, finished, and the next
  waiting job is claimed (flow scenario F2). No GUI yet; M2 waits until the
  GUI stack is locked.
- **Ticket worktrees (M4, core): built.** Opening a ticket probes the machine
  and creates its worktree with `git-coworktree` (git >= 2.36, working
  reflinks) or plain `git worktree add`, and records which one is active
  ([F4](docs/flow/F4-ticket-worktree.md)). Closing it removes the worktree
  with the same backend and drops the record ([F5](docs/flow/F5-ticket-closed.md));
  a dirty tree is refused and the branch is kept. The probes are the first
  pieces of M3; the wizard (benchmarks, stability report) and the lane UI
  are not built.
- **Specs, plans and grill (M5, core): built.** A spec lint enforces one
  behaviour, one failing-first acceptance test, the measured file limits and
  wiring as its own spec; a plan is grilled against the real checkout and
  then by a fresh reviewer per round, revised in place with its objections
  kept, and escalated after two failed rounds. Oversized plans are reported,
  not sent. All on events ([docs/specs.md](docs/specs.md),
  [F6](docs/flow/F6-spec-plan-grill.md)).
- **Coder harness, hooks and merge hooks (M6): built.** Stages run in worker
  processes (`fabricated work <lane>`), so a slow reviewer or coder never
  holds the daemon ([docs/workers.md](docs/workers.md)). An approved plan is
  coded in its ticket's worktree by any coder CLI, test first, through
  briefing, end-of-task lint and TDD hooks; failures and rejections are
  revised in place and escalate for re-spec when the budget is spent
  ([docs/coder.md](docs/coder.md), [F7](docs/flow/F7-coder-hooks.md)). On
  `code.done`, merge hooks re-run the checks, commit only the spec's files,
  push the branch and open a pull request through a forge adapter (GitHub
  via `gh`, token by reference); `pr.opened` is announced and routed
  ([docs/merge.md](docs/merge.md), [F8](docs/flow/F8-merge-pr.md)). Proven
  against a fake forge and a local bare remote, not a real GitHub.
- **Repo readiness gate (M7): built.** Greenfield repos are scaffolded
  cleanly (into an empty directory only); existing repos are audited in a
  throwaway copy of HEAD for language and build tool, tests, lint, smoke
  tests, benchmarks and a TDD audit (do tests fail when code breaks). The
  report goes to state and is announced as `repo.ready` or `repo.not_ready`;
  the coder and merge stages stay blocked until it is ready, all in a worker
  and on events ([docs/readiness.md](docs/readiness.md),
  [F9](docs/flow/F9-repo-readiness.md)).
- **Hardware wizard (M3, CLI): built.** `fabricated wizard` benchmarks CPU,
  RAM and disk, detects the GPU (or says there is none), assigns a tier from
  documented defaults (labelled as defaults, not measured), writes the
  profile to `state/machine.json` beside the git and copy-on-write probe, runs
  a flow check and a canary on the machine's real worktree backend, and
  reports pass or fail and whether coworktree savings apply, all by events
  (`wizard.requested` → `wizard.profiled` → `wizard.verified`). The wizard
  screen waits for the GUI ([docs/wizard.md](docs/wizard.md),
  [F10](docs/flow/F10-wizard.md)).
- **Gates and System 1 (M10, no GUI): built.** A `gate` stage runs a
  configurable list of checks on a coded change or a pull request (tests,
  lint, acceptance test, spec conformance, blast radius, fail-closed
  coverage, System 1) and announces `gate.passed`, `gate.failed` (back to the
  coder), `gate.held` (resolved with `fabricated resolve`) or, after repeated
  failures, `gate.escalated` for re-spec. System 1 is an adapter interface
  with a rule-based adapter and a JSON command adapter for a local engine; no
  model is bundled ([docs/gates.md](docs/gates.md),
  [docs/system1.md](docs/system1.md), [F11](docs/flow/F11-gates.md)).
- **Plant Manager (M9, no GUI): built.** When a ticket reaches review or
  escalates, a `plant-manager` stage writes a review packet (spec, plan, grill
  history, gate results, diff summary, test output) and a briefing to
  `state/plant-manager/<ticket>/` and announces `pm.review.requested`. The
  operator hands the briefing to their own subscription CLI; Fabricate runs
  none and needs no API key. `fabricated pm decide` records approve, revise
  (back to the coder) or respec as `pm.*` events, routed by config
  ([docs/plant-manager.md](docs/plant-manager.md), [F13](docs/flow/F13-plant-manager.md)).
- **Outside watchdog: built.** The core has no timers, so a worker that dies
  holding an order, or a build or reviewer that never returns, is found by
  `fabricated watchdog`, run by an external health check. It reports orders
  whose worker process is gone (pid and start time recorded, so a reused pid is
  no alibi) or that ran past a threshold, writes `state/watchdog/report.json`,
  announces `watchdog.stuck`, and with `--requeue` puts a dead worker's order
  back. It also reports a lane with orders waiting and no worker running
  (`--pending-grace`). It never kills a process, starts none, and never requeues
  a slow-but-alive worker
  ([docs/watchdog.md](docs/watchdog.md), [F14](docs/flow/F14-watchdog.md)).
- **Recipes (M11): built; telemetry is not.** A recipe pins Fabricate, tools,
  models and config files by version or hash, names a hardware tier, and
  carries a benchmark and canary it must pass. `fabricated recipe check`
  confirms the schema and pins, `recipe run` runs it and writes a sealed
  result report (pass or fail, timings, machine profile and tier), and
  `recipe verify` checks a report against its recipe. One example recipe,
  [recipes/baseline-cpu-only](recipes/baseline-cpu-only/), passes on a plain
  Linux box. Nothing is collected or sent anywhere
  ([docs/recipes.md](docs/recipes.md), [F12](docs/flow/F12-recipes.md)).
- **Single writer:** only one process writes lane state (an OS file lock, [F3](docs/flow/F3-single-writer.md)); `emit`, `finish` and `state` are safe next to a running daemon.
- **CI:** the workflow is in [docs/ci/](docs/ci/) and is not on yet (see
  that README). Run `scripts/check.sh` before pushing.
- **Private.** The repo stays private until Tom decides to publish it.
- **Licence.** [MIT](LICENSE). Copyright (c) 2026 Tom Whitbread. Third-party notices: [docs/THIRD-PARTY.md](docs/THIRD-PARTY.md).

Factory defaults that Fabricate will follow, and will install into repos it
manages, live in [docs/RULES.md](docs/RULES.md). Community recipes will live
in [recipes/](recipes/).

## Try the daemon core

Needs a stable Rust toolchain, 1.89 or newer (see `rust-toolchain.toml`).

```sh
cargo build -p fabricate-daemon
B=target/debug/fabricated
C=examples/single-host/fabricate.toml

$B --config $C emit spec.saved --payload '{"spec":"001"}'
$B --config $C drain      # routes it onto the `coder` lane; the free slot claims it
$B --config $C state      # shows the job as running, with its slot
$B --config $C finish coder <event_id>   # a worker reports it ended (or --status failed)
$B --config $C drain      # frees the slot and claims the next waiting job
$B --config $C probe      # git version, filesystem, reflink test, and the worktree backend it would use (read-only)
$B --config $C open T-1   # ticket.opened; drain (or run) makes a worktree for T-1 on branch fabricate/T-1
                          # (set repo.checkout in the config to a local clone first)
$B --config $C lint specs/x.md   # check a spec against the format and size limits (read-only)
$B --config $C work coder --drain   # a worker: does the staged lane's waiting work (without --drain it watches)
$B --config $C close T-1  # ticket.closed; drain (or run) removes the worktree and keeps the branch
$B --config $C run        # daemon: wakes waiting lanes, drains the backlog, then reacts to new events
                          # (run and drain take the single-writer lock; emit, finish, state do not)
```

Every command prints one JSON object per line.

| Piece | Where |
|---|---|
| `fabricate.toml`, with secrets by reference (`env` or `file`, never a value) | `crates/fabricate-core/src/{config,secrets}.rs` |
| Events and the on-disk inbox contract (`inbox/{tmp,events,processed,rejected}`) | `crates/fabricate-core/src/{event,inbox}.rs` |
| Routing (exact kind, then the longest `prefix.*` glob) | `crates/fabricate-core/src/router.rs` |
| Lane state: queued and running jobs per slot (`state/lanes/<lane>.json`, atomic, idempotent per event), finished records (`state/finished/`) | `crates/fabricate-core/src/lanes.rs` |
| Dispatcher and scheduler (inbox -> route -> lane; `job.queued` / `job.finished` -> claim) | `crates/fabricate-core/src/dispatcher.rs` |
| Daemon and CLI (`fabricated`; filesystem events, no polling) | `crates/fabricate-daemon/src/main.rs` |
| Machine probes (git version, filesystem, reflink test, backend choice) | `crates/fabricate-core/src/probe.rs` |
| Worktrees and ticket records (`state/tickets/`, `state/machine.json`) | `crates/fabricate-core/src/{worktree,tickets}.rs` |
| Spec format and lint; plan grill and its history (`state/plans/`) | `crates/fabricate-core/src/{spec,grill}.rs`, [docs/specs.md](docs/specs.md) |
| Flow scenarios F1–F20 (routed, jobs, single writer, ticket open and close, spec → plan → grill, coder, merge, readiness, wizard, gates, recipes, Plant Manager, watchdog, quickstart, planner, plan writer, webhook, control, issue webhook) | [docs/flow/](docs/flow/) |
| No-timers guard (RULES §1) | `crates/fabricate-core/tests/no_timers.rs` |

## Intended shape (not built yet)

- A Rust core and headless daemon.
- A cross-platform desktop GUI, starting with an isomorphic stack such as
  Tauri on that Rust core.
- The wizard screen (the CLI wizard is built, see above).
- A repo readiness gate before autonomy is turned on.
- `git-coworktree` as the default worktree command, with a fallback to plain
  `git worktree add` when the disk or git version cannot do copy-on-write.
- Holding and releasing gated changes from the GUI (gates and the System 1
  adapter are built, see above).
- A community `recipes/` directory of machine-verifiable setups.

See the [milestone plan](docs/PLAN.md#7-milestone-plan) for the path from
this empty-repo foundation to a usable v1.

## Licence

This project is licensed under the MIT License. See [LICENSE](LICENSE).
Copyright (c) 2026 Tom Whitbread.

Third-party crates, and the notices some of their licences require, are listed in
[docs/THIRD-PARTY.md](docs/THIRD-PARTY.md). Tools Fabricate may invoke, such as
[git-coworktree](https://github.com/dwisiswant0/git-coworktree) (Apache-2.0),
are not shipped here and keep their own licences.
