# Fabricate — product plan

**Status:** foundation, 2026-12-03 ICT. This is the agreed plan for the
new repository, not an implementation.
**Licence:** MIT. Copyright (c) 2026 Tom Whitbread. See [LICENSE](../LICENSE).
**Visibility:** the repository was private during development and is public
since 21 December 2026, with v0.1.0 released.
**Supersedes:** the 2026-11-20 packaging design log in Thicket
(`docs/design/fabricate-packaging.md` in `tomtom87/countrycoyote`). That
document proposed extracting the live Python pipeline into a package. The
2026-11-26 direction below replaces that shape. Useful inventory from the
November 20 log — what is generic versus product-specific, config and
secrets rules, and the risk of leaking private history — is carried forward
in §6.

This plan records decisions Tom made on 26 November and 3 December 2026.
Open decisions still for Tom are listed in §8. The licence is decided and
is not in that list.

## 1. Vision

Fabricate is a software factory that anyone can run: a portable plant for
turning tickets into reviewed, tested, merged work, using the methodology
that made a production pipeline trustworthy, without requiring that
pipeline's hardware or its product.

People should be able to enjoy it on a single-GPU homelab or on a
multi-slot or cloud host. The factory is modular across those tiers. A
wizard measures the machine, tunes it, and proves it is stable before
autonomy is switched on.

## 2. What it is, and what it is not

**It is:**

- A rock-solid **headless daemon in Rust**.
- A beautiful **cross-platform desktop GUI**. Users log in and manage the
  factory from the GUI. The starting stack is an isomorphic multi-platform
  one such as **Tauri on the Rust core**.
- A plant you operate, not a script you babysit in a terminal.

**It is not:**

- A terminal-only or TUI-only product. A CLI may exist for automation and
  debugging; it is not the product.
- A lift-and-shift of Thicket's Python tree, or a publish of Thicket git
  history. This is a fresh repository.
- A headless loop that bills frontier APIs in the background. Subscription
  tools join as an interactive Plant Manager layer, through the user's
  official CLI.
- A fork of someone else's review or floor-view codebase. Design references
  are listed in §5; their code is not copied.

## 3. Architecture

### 3.1 Headless daemon (Rust)

The daemon is the plant floor. It owns events, lanes, state, hooks, and
talks to git and to coder processes. It must be safe to run unattended on
a home server or a cloud box, with the GUI connected locally or remotely.

It is event-driven, as [RULES.md](RULES.md) §1 requires. Timers, cron, and
polling do not belong in the core.

Configuration is one file, `fabricate.toml`, covering the repo, state root,
lanes, model hosts, mode presets, plugins, health checks, and alert
recipients **by reference**. Secrets stay out of the config: each secret is
named by an environment variable or a file path and resolved at runtime.
Hosts are a list of roles (`orchestrator`, `llm`, `ci`, `backup`, and later
ones as needed) with an address and a transport (local or ssh). Nothing
assumes a particular LAN.

The on-disk state layout (`inbox/`, `specs/`, `runs/`, and the like) is a
stable contract, so the flow test and the GUI can rely on it.

### 3.2 Desktop GUI

The GUI is how a person signs in, watches the floor, answers a "Need you"
prompt, reviews a gate, and runs the wizard. It talks to the local (or
configured) daemon. Early builds can target a documented subset of
platforms; the intended product runs on the major desktop systems.

Tauri on the Rust core is the recommended starting stack because the daemon
and the app can share the core. That choice is a recommendation, not a
locked decision; see §8.

### 3.3 Event-driven core

Work starts because something changed. The dispatcher routes file-drop
events, forge webhooks, job results, and control messages onto lanes. One
lane owns one scarce resource (a local coder slot, CI, a merge train).

Idle work is allowed only as a framework that yields the moment a real
event arrives. Idle jobs are plugins, not hard-coded product tasks.

### 3.4 Floor view

The operator's main surface is a live floor:

- A live lane per ticket.
- The agent currently on each lane.
- ETAs drawn from run history, not guesses.
- Stale data dims, so a quiet lane is not mistaken for a fresh one.
- A **Need you** bar for anything that is blocked on the operator.

Visual design is fresh. Ideas from
[theexperiencecompany/inflight](https://github.com/theexperiencecompany/inflight)
are a design reference only. As of 28 November 2026 that project had no
licence. **Do not copy its code.**

### 3.5 Gates and System 1

Gates are a first-class stage and decision layer, not a side script. A
change can be held, scored, and released from the GUI.

Fabricate will support a **local-hosted Jev-style System 1 engine** as a
gate and review aid. Support is required; whether v1 bundles an engine or
ships an adapter is an open decision (§8).

### 3.6 Plant Manager

Claude, Grok Build, Codex, and Gemini slot in as an interactive **Plant
Manager**: review, check-in, and grilling, through the user's official CLI
and existing subscription. This is a person-in-the-loop (or official-CLI
session-in-the-loop) layer.

It is not a headless multi-provider loop, and it must not require a
separate metered API bill to use the factory.

### 3.7 Hardware wizard and portability

A setup wizard, or local agent, benchmarks the machine and tunes the
factory to it: CPU, RAM, disk, GPU count and memory, git version, and
whether the filesystem can do copy-on-write worktrees. It then verifies
stability with the **flow check and canary**, and writes a machine profile.

The same factory should degrade cleanly from a multi-slot or cloud host
down to a single-GPU homelab: fewer lanes, smaller models, same contracts.

### 3.8 Repo readiness gate

Onboarding a repo is a gate, not a courtesy checklist. Autonomy stays off
until it is green.

- **Greenfield repos** are scaffolded cleanly (layout, tests, hooks, CI
  stubs, rules).
- **Existing repos** get benchmarks, smoke tests, and a TDD audit. Gaps are
  reported; the operator decides what to fix before autonomy.

### 3.9 Engineering methodology, as defaults

Fabricate installs and enforces the methodology in [RULES.md](RULES.md):

- Phased plans.
- Reset prompts when a slice is picked up.
- Git worktrees (§3.10).
- Briefing hooks before a coder starts.
- Fast local lint and TDD hooks at the end of a task.
- Merge hooks.
- Small specs: one behaviour, at most two non-test code files.
- The repository is the single source of truth.
- The flow test is the definition of done.

### 3.10 Worktrees and git-coworktree

Tom chose [git-coworktree](https://github.com/dwisiswant0/git-coworktree)
(Apache-2.0) as Fabricate's **default worktree command** (3 December 2026).
It is a drop-in for `git worktree`. On filesystems that support
copy-on-write it shares disk blocks with the original checkout instead of
copying every file. The author's figures for a new Linux-kernel worktree
are about 1.65 GB down to about 39 MB.

Copy-on-write savings apply only when:

- the filesystem is **APFS** (macOS), **btrfs**, or **XFS**, and
- **git is 2.36 or newer**.

Otherwise Fabricate falls back to plain `git worktree add`, which is
correct and safe and saves no space. The wizard reports which path is
active.

Note for our own machines: gcmail's disks are ext4 and its git is 2.34.1,
so coworktree would take the fallback there and save nothing. That is
expected, and it does not change the default.

### 3.11 Reviewer

Review in the factory should be a lightweight, homelab-native step:

- Blast-radius checks: what does this change actually touch?
- Fail-closed coverage gates: if coverage cannot be shown, the gate does
  not open.
- Anti-spiral re-verification: a failed check goes back for a re-spec or a
  fresh review, not into an unbounded retry loop.

Ideas from [airshelf/graph-review](https://github.com/airshelf/graph-review)
inform this design. **Do not fork its LangGraph stack.**

### 3.12 Community recipes and telemetry

`recipes/` holds machine-verifiable setups: pinned versions plus a
benchmark and canary report. See [recipes/README.md](../recipes/README.md).
Shared benchmarks live alongside recipes once the harness can produce them.

Optional **anonymous opt-out telemetry** may ship later:

- **Tier 1:** a working heartbeat (the factory is up).
- **Tier 2:** anonymous performance stats.
- **Never:** code, repo names, file paths, prompts, or ticket text.

Nothing is collected in this foundation slice. Fields and the default
(on, with a clear disclosure and an off switch) should be confirmed before
any collection ships (§8).

### 3.13 Intended repository layout (later)

This skeleton does not add a Rust workspace yet. When implementation
starts, the expected shape is:

```
fabricate/
  crates/
    fabricate-core/      # events, config, state contracts, rules helpers
    fabricate-daemon/    # headless plant
    fabricate-gui/       # Tauri (or chosen) desktop app
  recipes/               # already present; machine-verifiable later
  docs/                  # PLAN, RULES, later a lessons log and quickstart
  examples/              # single-host and later multi-host
  tests/flow/            # flow scenarios and canaries
```

User plugins (idle jobs, health checks, gates) register through a single
registry. Product-specific work from any one company stays out of the core.

## 4. Lessons from Thicket to bake in

These are product defaults, not folklore:

1. **Event-driven, not timers.** If you need to wait, name the event that
   will arrive.
2. **Spec-first TDD.** The test asserts trigger → handler → effect before
   the behaviour is written.
3. **Plans are grilled by a fresh reviewer before coding.**
4. **Small specs:** one behaviour, at most two non-test code files, and a
   short file list.
5. **The repository is the single source of truth.**
6. **Never discard rejected plans; revise them.**
7. **The flow test is the definition of done.** Every incident adds a
   scenario.
8. **Keep a lessons log**, and turn lessons into checks.

The factory core should also stay generic: no hard-coded product paths,
operator names, or LAN layout. The November 20 review of Thicket found
dozens of those couplings; Fabricate must not repeat them.

## 5. Design references

| Reference | Use | Constraint |
|---|---|---|
| [dwisiswant0/git-coworktree](https://github.com/dwisiswant0/git-coworktree) | Default worktree command | Apache-2.0; invoke it, do not vend unless later needed. Fallback is plain `git worktree add`. |
| [theexperiencecompany/inflight](https://github.com/theexperiencecompany/inflight) | Floor-view ideas | Design reference only. No licence as of 28 November 2026. Do not copy code. |
| [airshelf/graph-review](https://github.com/airshelf/graph-review) | Review-gate ideas | Ideas only. Do not fork the LangGraph stack. |

## 6. Relationship to the 20 November 2026 packaging log

The November 20 log is a useful inventory of the live Thicket pipeline
(dispatcher, lanes, grill, coder harness, idle framework, CI and merge
train, health, ops UI, flow test) and of what is generic versus
product-specific. It proposed a Python package extracted from that tree,
then a later rewrite.

That packaging shape is **not** the plan for this repository. Fabricate
starts here as a Rust daemon and a desktop GUI, in a fresh repo, under MIT.
Thicket remains its own product. If Thicket later consumes Fabricate, that
will be a pinned dependency with Thicket-specific plugins, not a reason to
publish Thicket history.

Carried forward from that log:

- One config file; secrets by reference, never in git.
- Hosts as roles and transports, not a hard-coded LAN.
- A documented state-directory contract.
- Publish only a fresh history, and scan for secrets before any public
  release.
- Do not overclaim autonomy until the factory has completed real tickets
  unaided. Frame early releases honestly.

## 7. Build plan and status

Path from this empty repository to a usable v1. Dates are not committed.
A part of the plan is not done until it meets its exit, including a
flow-test scenario where one is named.

Implementation of the daemon and GUI is **out of scope for this foundation
slice**. The slice ends when this plan is on `main`.

**v0.1.0 shipped** on 21 December 2026 with everything in the status table
below marked built (the headless daemon and CLI, the Tauri v2 desktop app
with Factory Floor, Review & Gates, Code Graph, Config & Plugins and Wizard,
remote daemon connections, the MCP server, recipes and packaging scripts).
**Post-v0.1 roadmap:** the items still open are listed in the "Waiting on"
column and in §8, for example macOS and Windows desktop builds, telemetry,
a bundled System 1 engine and live GUI updates.

### Status at a glance (2026-12-03)

"Built (no GUI)" means the part that needs no GUI is done and flow-tested; the
exit as written still needs the GUI. What each result does and does not show
is on [proven.md](proven.md).

| Feature | Status | Flow | Waiting on |
|---|---|---|---|
| Plan and skeleton | Done | | |
| Daemon core | Built | [F1](flow/F1-event-routed.md), [F2](flow/F2-job-lifecycle.md), [F3](flow/F3-single-writer.md); webhook source [F18](flow/F18-webhook.md) and control channel [F19](flow/F19-control.md) added 2026-12-11 | a real GitHub delivery through the webhook (loopback-only HTTP, a crash between the event and its dedupe record can still duplicate one; a stalled connection is closed after a read timeout since 2026-12-13) |
| Desktop shell | Built (Tauri v2, s45, [gui.md](gui.md)); remote daemon connections built in s48 (HTTP control API, CLI remotes, GUI host switcher) | Linux x86_64 binary built & verified live | macOS/Windows packaging; TLS in the built-in client (today: Tailscale/SSH tunnel/reverse proxy); live GUI updates |
| Hardware wizard | Built (CLI + Wizard tab in the desktop app, s46) | [F10](flow/F10-wizard.md) | GPU benchmark; measured tiers |
| Worktrees | Built | [F4](flow/F4-ticket-worktree.md), [F5](flow/F5-ticket-closed.md) | a real `git-coworktree` run on a copy-on-write filesystem |
| Specs, plans, grill | Built; issue source (`fabricated issue`) and planner stage added 2026-12-10 ([F16](flow/F16-planner.md)) | [F6](flow/F6-spec-plan-grill.md); one issue end to end with real Qwen ([qwen-coder.md](qwen-coder.md#one-issue-end-to-end-with-qwen-writing-the-plan-too-issue-4-2026-12-11)) | one issue only (#4, 2026-12-11): real Qwen as planner, plan writer and grill reviewer, and real `gh` read the issue, but the pull request was answered by a fake `gh` and the remote was a local bare repository; spec and plan each needed two attempts; the webhook source is built ([F18](flow/F18-webhook.md)), and an `issue-source` stage now turns its `forge.issue.opened` into the issue file, `ticket.opened` and `issue.fetched` for the planner ([F20](flow/F20-issue-webhook.md)), shown with signed POSTs from the test and a fake `gh`; a half-done fetch (file without `issue.fetched`) is completed by the next job, shown with hand-written leftovers, not a real crash; still no real GitHub delivery |
| Coder harness, hooks, merge | Built; the GitHub adapter was run twice against the real `gh`, including `[merge] token` ([forge probe](forge-probe.md)); the flows use a fake; one real Qwen Code run through the whole chain ([qwen-coder](qwen-coder.md)) | [F7](flow/F7-coder-hooks.md), [F8](flow/F8-merge-pr.md) | a real coder CLI; a token that can create a scratch repo; the env-reference path against real `gh` |
| Repo readiness | Built | [F9](flow/F9-repo-readiness.md) | more languages |
| Floor view | Built (s45, [gui.md](gui.md)) | Verified in Tauri desktop app | live push updates (currently manual refresh) |
| Plant Manager | Built (CLI + Review & Gates tab in s45, [gui.md](gui.md)) | [F13](flow/F13-plant-manager.md) | a real `gh` comment (opt-in `post_decisions` added 2026-12-13, tested with a fake `gh` only); decisions as real pull request reviews |
| Gates and System 1 | Built (CLI + GUI gate resolution in s45, [gui.md](gui.md)), adapter only | [F11](flow/F11-gates.md) | an engine (none is bundled) |
| Recipes and telemetry | Recipes built; **telemetry not started** | [F12](flow/F12-recipes.md) | telemetry fields and default (Tom); a second machine |
| Usable v1 | Built (docs side and desktop app shipped in v0.1.0) | [F14](flow/F14-watchdog.md), [F15](flow/F15-quickstart.md) | a recorded clean-machine GUI run of the exit |
| Outside watchdog (RULES §1) | Built | [F14](flow/F14-watchdog.md) | Windows |

### Foundation

**Plan and skeleton (foundation slice).** README, this plan, [RULES.md](RULES.md),
MIT `LICENSE`, contributing notes, `recipes/` placeholder, and a
`.gitignore` that keeps secrets out. The repository was private at that point.
**Exit:** this commit is on `main`. **Status:** done (`a3ce8c9`).

### Core plant

**Daemon core.** Rust workspace, event bus, `fabricate.toml`, secrets
by reference, an inbox contract, and routing onto at least one lane. No
timers in the core.
**Exit:** unit tests plus a first flow scenario: an event is emitted, routed,
and observed as state.
**Status (2026-12-03):** built. The `fabricate-core` and `fabricate-daemon`
crates are on `main`, with flow scenarios [F1](flow/F1-event-routed.md)
(event routed) and [F2](flow/F2-job-lifecycle.md) (a job is queued, claimed
into a lane slot, finished, and the next one claimed) and a no-timers guard
all passing locally. CI runs locally through
`scripts/check.sh` until the workflow in `docs/ci/` is enabled. Workers that
run claimed jobs came with the workers and coder harness
([workers.md](workers.md)).
Added 2026-12-11: the forge webhook source ([webhook.md](webhook.md),
[F18](flow/F18-webhook.md)) and the control channel ([control.md](control.md),
[F19](flow/F19-control.md)). Not yet covered for them: a real GitHub delivery
(the webhook is loopback-only plain HTTP, skips a repeated delivery id but a crash
between writing the event and recording the id can still duplicate one).
Added 2026-12-13: the webhook HTTP listener sets a read timeout on every
accepted connection (`[webhook] read_timeout_ms`, default 30 s), so a client
that stalls mid-request is closed instead of holding its thread. Tom approved
this as the one exception to the no-timers rule, at the HTTP listener
boundary only; the daemon core stays timer-free. The timeout is per read.
Added 2026-12-13: the webhook seen store is capped (`[webhook] seen_limit`, default
1000); recording a delivery id prunes the oldest records, event-driven with no timer.
Added 2026-12-13: one F19 test runs a live `fabricated run` daemon beside the
`fabricated control` listener; an `open` command over the socket makes the
daemon open the ticket's worktree on its own, with no `drain` by hand
(`emit` and `close` through a running daemon are not shown).
Added 2026-12-13: local-only metrics and an event log tail ([metrics.md](metrics.md)):
`fabricated metrics [--since-ms MS]`, `fabricated log [--last N] [--kind K]` and a
read-only `metrics` control command summarise the inbox audit trail (kinds, lane
claims and durations, gate and code outcomes, rejected count) on request, with no
lock, network, telemetry or timers. Durations use the display-only `emitted_at_ms`.
Added 2026-12-13: MCP-first control ([mcp.md](mcp.md)): `fabricated mcp` is a stdio-only
JSON-RPC 2.0 Model Context Protocol server (no listener, timers or new dependencies) with six
tools: `factory_status`, `get_metrics`, `tail_logs`, `emit_event`, `open_ticket` and
`close_ticket`. Reads reuse the `state`/metrics code; changes go over the existing control socket,
so its invariants stay the single source of truth. Claude Code, Claude Desktop, Cursor, Qwen Code
CLI, OpenCode and Grok can therefore drive the factory with no bespoke chat client.
Added 2026-12-13: richer MCP ([mcp.md](mcp.md)): four more tools (`list_tickets`, `get_ticket`,
`pm_decide`, `resolve_gate`; ten in all) give clients plain-English ticket context (title, stage,
plan/code/gate/plant-manager/PR status, running jobs, spec text) and let them record a plant
manager decision or resolve a held gate over the control socket (new `decide` and `resolve`
control commands, [control.md](control.md)); four MCP resources (`fabricate://state`, `metrics`,
`logs/recent`, `tickets`) read through the same code. Still stdio only, no timers or new dependencies.
Added 2026-12-14: two executive views, `get_config` and `project_status` (twelve tools, six resources; also `fabricated config` and
`fabricated project-status`, [mcp.md](mcp.md)): the effective workers, coders, CI, System 1 and webhook configuration with no secret values, and
the semver, ticket counts, gate pass rate and the list of everything waiting on a human.
Added 2026-12-14: `project_status` gains stage timings and per-open-ticket ETAs (medians per pipeline stage from recently closed tickets), the latest failing gate checks per open ticket, open bugs (forge tickets labelled bug) and open questions (the awaiting-PM and held-gate entries of `attention`), [mcp.md](mcp.md).
Added 2026-12-14: code graph data, `code_graph` (thirteen tools, seven resources; also `fabricated graph` and the resource `fabricate://graph`, [mcp.md](mcp.md)):
the managed repo's workspace crates and the dependencies between them, from `cargo metadata`; a non-Rust repo or a metadata failure gives a structured error with an empty graph.
 Added 2026-12-14: `set_config` (fourteen tools, seven resources; also `fabricated config set <key> <json-value> [--dry-run]`, [mcp.md](mcp.md)):
 change one factory setting by its `get_config` key, keeping comments and formatting (`toml_edit`, already in the lockfile via `toml`), re-validating the whole file before an atomic write, with `dry_run`, secret keys refused without echoing values, and a `config.changed` audit event. This makes the Factory Config surface editable by agents.
Added 2026-12-14: a `coverage` field on `project_status` for Logs & Coverage ([mcp.md](mcp.md)): the latest coverage percent per open ticket and for the project, from the coverage checks in the gate records, with `min_percent`, pass/fail and the last 10 values per ticket for a sparkline. Gap: coverage covers only the changed code files of each gate run, not the whole repo.
Added 2026-12-14: plugins and repos config, `list_plugins`, `add_plugin` and `remove_plugin` (seventeen tools, eight resources; also `fabricated plugins [list|add|remove]` and the resource `fabricate://plugins`, [mcp.md](mcp.md)): an extensible registry of plugin/source entries (`[[plugins]]` in `fabricate.toml`; kinds github, npm, homebrew, apt and graphify are one table row each) edited through the same validated, atomic, audited path as `set_config`, with sources checked so no credential or shell metacharacter can be stored. Registry only: nothing is installed or executed yet.
Added 2026-12-14: hot config reload ([mcp.md](mcp.md)): a running `fabricated run` applies each `config.changed` event by re-reading and re-validating `fabricate.toml` and rebuilding its router and lanes, with no timers or polling. `restart_required` is now true only for restart-only keys (`factory.state_root`, `webhook.*`, `plant_manager.*`, `repo.forge/owner/name`), which keep their running values and are listed as `pending_restart`; an invalid file is refused and the old config kept.
Added 2026-12-14: ETAs account for time already spent (s29, [mcp.md](mcp.md)): each open ticket's `eta_ms` in `project_status.timing` now counts only the time left in its current stage, `max(0, stage median - in_stage_ms)`, plus the medians of the later stages, and each ticket carries an `overdue` flag, true when it has spent longer than its current stage's median.
Added 2026-12-14: module-level code graph (s30, [mcp.md](mcp.md)): `code_graph` takes an optional `level` (`crate` by default, or `module`; also `fabricated graph --modules`), and the module level adds each crate's modules as nodes with `contains` and `uses` edges alongside the crate graph. Module files come from following `mod NAME;` declarations; `#[path]`, `include!`, macros and `cfg` are not followed, and `mod` cycles are guarded.

**Desktop shell.** The chosen GUI stack talks to the daemon. The
operator can sign in or unlock the local factory and see a placeholder
floor and daemon health.
**Exit:** the app starts on a documented platform set and shows live health
from the daemon.
**Status (2026-12-18, s45):** built as a Tauri v2 desktop app
(`apps/desktop/`, [gui.md](gui.md)) over a headless Rust command layer
(`crates/fabricate-core/src/gui_api.rs`) with zero duplicated business logic
and zero timers. Includes Portfolio sidebar, Factory Floor, Review & Gates
(Plant Manager briefings + Approve/Revise/Respec + Gate Pass/Fail),
multi-language Code Graph (SVG), and Config & Plugins (with dry-run diff
preview). Excluded from the root Cargo workspace so headless machines without
WebKit/GTK stay green; built and verified live on Linux x86_64.

**Hardware wizard.** Benchmarks CPU, RAM, disk, and GPU; detects git
version and copy-on-write filesystem support; writes a machine profile;
runs the flow check and canary.
**Exit:** the wizard produces a profile and a pass or fail stability report,
and tells the operator whether coworktree savings apply.
**Status (2026-12-03):** the CLI side is built and demonstrated by
[F10](flow/F10-wizard.md); design in [wizard.md](wizard.md). `wizard.requested`
is profiled by a worker (CPU, RAM and disk benchmarks as fixed work timed with
the one stopwatch; GPU detected through `nvidia-smi` or `system_profiler`, not
benchmarked, and `no GPU detected` when there is none) and written to
`state/machine.json` beside the git and copy-on-write probe, with a tier from
documented defaults labelled as defaults, not measured. `wizard.profiled` is
verified: the built-in flow check (repeated) and optional real F-scenarios
(`flow_commands`), and a canary through the real worktree backend, coder
harness and merge hooks into a scratch remote with a dry-run forge. The
result is a pass or fail report in `state/wizard/` and `wizard.verified`; the
operator is told whether coworktree savings apply. `fabricated wizard` exits
non-zero on a fail. Autonomy can optionally wait on a passing report
(`[wizard] require_verified`, default off). The desktop app has a Wizard tab
(s46, [gui.md](gui.md)). Not built: a GPU benchmark, AMD/Intel GPU detection
on Linux, Windows OS-level numbers, measured tier thresholds, and applying the
tier to lane slots (it only suggests).

### Factory loop

**Worktrees.** `git-coworktree` is the default when git is 2.36 or
newer and the filesystem is APFS, btrfs, or XFS; otherwise `git worktree
add`. The wizard and the lane UI show which path is active.
**Exit:** opening a ticket lane creates a worktree with the chosen backend;
tests cover both paths.
**Status (2026-12-03):** the core is built and covered on both paths by
[F4](flow/F4-ticket-worktree.md) and [F5](flow/F5-ticket-closed.md); the
active backend is recorded on each ticket and in machine state, and closing
a ticket removes its worktree with that backend (dirty trees are refused,
the branch is kept). The wizard reports it (CLI). The desktop Wizard tab
shows the machine profile, including the backend ([gui.md](gui.md)).

**Specs, plans, and grill.** Spec format and lint, size limits from
[RULES.md](RULES.md), plan then grill by a fresh reviewer, rejected plans
kept and revised.
**Exit:** a sample ticket goes issue → spec → plan → grill pass or fail,
with history preserved in the repo.
**Status (2026-12-03):** core built, covered by [F6](flow/F6-spec-plan-grill.md);
format and rules in [specs.md](specs.md). Spec lint (one behaviour, one
failing-first acceptance test, ≤2 code and ≤7 listed files from the measured
data, wiring as its own tiny spec, no timers); plan grill (static checks
against the checkout, size budget, a fresh reviewer process per round,
revise in place with objections kept in the plan and `state/plans/`,
escalation after two failed rounds, blocked until a re-spec); stages run on
`job.claimed`. Added 2026-12-10: a forge issue source (`fabricated issue`) and
a planner stage ([F16](flow/F16-planner.md)), then a plan writer
([F17](flow/F17-plan-writer.md)). On 2026-12-11 one issue (#4) went from the
forge to a pull request with real Qwen as planner, plan writer, grill reviewer
and coder, and real `gh` read the issue
([qwen-coder.md](qwen-coder.md#one-issue-end-to-end-with-qwen-writing-the-plan-too-issue-4-2026-12-11)).
Limits of that run: one issue, one model; the pull request was answered by a
fake `gh` and the remote was a local bare repository. On 2026-12-13 issue #5 (DRY: `RepoRef::from_config`) went the whole way on the real forge: real `gh`, real Qwen at every model step, a real push and [PR #6](https://github.com/tomtom87/fabricate/pull/6), merged as `73f2689` with issue #5 closed (see [proven.md](proven.md)); the Plant Manager review was requested but no decision was recorded. Not built: committing the
grill history (coder harness and steward). Added 2026-12-11: an `issue-source` stage bridges the webhook source
([F18](flow/F18-webhook.md)) to the planner. A `forge.issue.opened` delivery
routed to it becomes the issue file, `ticket.opened` and `issue.fetched`, which
the planner stage reads ([F20](flow/F20-issue-webhook.md)). That flow uses
signed POSTs from the test, a fake `gh` and a scripted planner; a real GitHub
delivery through it is not shown. One F20 test runs it with a live daemon: a
real `fabricated run`, live `work issue-source` and `work planner` processes and
the webhook listener carry one signed delivery to `spec.saved` on filesystem
events alone (no drain by hand). The stages run in their own `work` processes,
not inside the daemon. Added 2026-12-13: `fabricated issue` now emits `ticket.opened` before `issue.fetched` (the
stage order), so a crash between them can no longer start the planner on an unopened ticket or announce an issue twice on a re-run.

**Coder harness and hooks.** Briefing hooks, end-of-task lint and TDD
hooks, merge hooks. A failed spec check returns for re-spec, not a retry
spiral.
**Exit:** a canary ticket is implemented in a worktree with hooks, and a
pull request is opened.
**Status (2026-12-03):** built, and the exit is met against a fake forge.
Covered by [F7](flow/F7-coder-hooks.md) (harness and hooks) and
[F8](flow/F8-merge-pr.md) (merge hooks and the pull request); see
[coder.md](coder.md), [merge.md](merge.md) and [workers.md](workers.md).
Stages run in worker processes (`fabricated work <lane>`), not in the
daemon, on events alone. An approved plan is coded in its ticket's worktree
by any coder CLI: briefing hook, test first (the acceptance test must fail
before code changes), end-of-task lint hooks, then the TDD hook. On
`code.done` the merge hooks re-run the lint and the test, commit only the
spec's files on `fabricate/<ticket>`, push without force, and open a pull
request through a forge adapter (`pr.opened`, announced and routed). Failures
and rejections go back to the coder and are revised in place, with every
attempt kept; after the budget the ticket escalates for re-spec. The
canary was exercised with a fake `gh` and a local bare remote. On
2026-12-03 the merge stage also opened two real pull requests through the real
`gh` on the then-private repository (inherited `GH_TOKEN`, then `[merge] token` from
a file, with a sentinel in the process environment) and both were closed
unmerged; the adapter needed no change ([forge-probe.md](forge-probe.md)). Not built: GitHub through the API without `gh`,
other forges, merging the PR, and a real coder adapter. The outside
watchdog for a crashed worker's orders is built (see
[watchdog.md](watchdog.md), [F14](flow/F14-watchdog.md)).

**Repo readiness.** Greenfield scaffolding; existing-repo benchmarks,
smoke tests, and a TDD audit. Autonomy remains off until the gate is green.
**Exit:** both paths are demonstrated in flow tests.
**Status (2026-12-03):** built; both paths are demonstrated by
[F9](flow/F9-repo-readiness.md), design in [readiness.md](readiness.md). The
`readiness` stage runs in a worker. Greenfield: `repo.scaffold` lays out a
clean Python or Rust repo (a passing test, `scripts/check.sh`, pre-commit
hook, CI stub, RULES.md, example config) only into an empty directory, commits
it, and the result goes through the same audit. Existing repos: `repo.audit`
works on a throwaway copy of HEAD, never the checkout; it detects language and
build tool, finds tests and lint, builds, tests, lints and smoke-tests with
timings as the benchmarks, and runs a TDD audit (tests exist, run green, and
fail when a source file is emptied). The report is written to
`state/readiness/` with a history and announced as `repo.ready` or
`repo.not_ready` with reasons. The coder and merge stages are blocked until
the last audit is ready (`[readiness] require_ready`, default true). Not
built: scaffolds beyond Python and Rust, mutation testing finer than emptying
a file, any limit on the benchmark timings (no measured data), a re-audit
trigger when the repo changes. The outside watchdog now flags a hung build
(an order active past a threshold; [watchdog.md](watchdog.md)).

### Operator experience

**Floor view.** Live lane per ticket, agent on each lane, ETAs from
run history, stale-data dimming, and a Need you bar. Fresh visual design.
**Exit:** an operator can watch and act from the GUI without using the
terminal for ordinary work.

**Plant Manager.** Official CLIs for Claude, Grok Build, Codex, and
Gemini, used for interactive review and check-in from the GUI.
**Exit:** a plan or pull request can be reviewed that way without a
required metered API key for those providers.
**Status (2026-12-03):** the parts that need no GUI are built and
demonstrated by [F13](flow/F13-plant-manager.md); design in
[plant-manager.md](plant-manager.md). Fabricate never runs the review CLIs:
it prepares the review and records the decision. A `plant-manager` stage, on
`pr.opened`, `pr.updated`, `gate.held`, `gate.escalated`, `plan.escalated` or
`code.escalated`, writes a packet per ticket (spec, plan, grill history, coder
attempts, gate results, diff summary, test output) and a briefing from a
replaceable template to `state/plant-manager/<ticket>/`, and announces
`pm.review.requested`. `fabricated pm brief` prints the briefing for the
operator's own CLI; `fabricated pm decide <ticket> approve|revise|respec`
records one decision per review and emits `pm.approved`, `pm.revise` (taken
by the coder like a review rejection) or `pm.respec`, routed by config. The
desktop Review & Gates tab is the GUI's review screen (s45, [gui.md](gui.md)).
Added 2026-12-13 (Tom approved: opt-in): `[plant_manager] post_decisions = true`
(default false) makes `pm decide` also post the decision as a comment on the
ticket's pull request or `GH-<n>` issue through the `Forge` adapter. Tested
with a fake `gh` only (spec s12); a failed post is reported, not retried, and
does not undo the decision.

**Gates and System 1.** Gates as a first-class stage. Support for a
local-hosted Jev-style System 1 engine. Blast-radius checks, fail-closed
coverage, anti-spiral re-verification.
**Exit:** a change can be held at a gate and resolved from the GUI.
**Status (2026-12-03):** the parts that need no GUI are built and
demonstrated by [F11](flow/F11-gates.md); design in [gates.md](gates.md) and
[system1.md](system1.md). The `gate` stage runs in a worker on `code.done`,
`pr.opened`, `pr.updated` or `gate.requested`: a configurable, ordered list
of checks (commands for tests and lint, the acceptance test, spec
conformance, blast radius with the RULES §5 limits as defaults and denied
paths, fail-closed LCOV coverage of changed code files, and System 1), each
pass, fail or hold with a reason. It announces `gate.passed`, `gate.failed`
(back to the coder, which revises with the reasons), `gate.held`, or after
`max_failures` on one spec `gate.escalated` for re-spec, then `gate.blocked`
until the spec changes (anti-spiral). A held change is resolved by a
`gate.resolve` event (`fabricated resolve <ticket> pass|fail`), which is what
the desktop GUI emits. System 1 is adapter-only, per the open decision (§8): a
`System1` interface, a built-in rule-based adapter, and a `command` adapter
that speaks a JSON protocol to any local engine; no model is bundled. Not
built: a bundled engine, coverage formats other than LCOV, blast radius
beyond the changed files, and System 1 outside the gate.

### Community and usable v1

**Recipes and telemetry.** At least one verifiable recipe (pinned
versions plus a benchmark and canary report). Optional opt-out anonymous
telemetry as in §3.12, off or unused until fields are confirmed.
**Exit:** the example recipe verifies on a clean machine; telemetry can be
disabled and cannot send code or repo details.
**Status (2026-12-03):** the recipe and benchmark harness is built; telemetry
is **not** started and nothing is collected (its fields and default are
Tom's open decision, §8). A recipe (`recipes/<name>/recipe.toml`, schema 1)
pins Fabricate, tools (version requirements), models (SHA-256 of a local
file; none bundled) and config files (SHA-256), names a target hardware tier,
and names a benchmark and canary it must pass (the wizard's flow check and
canary) with optional minimum speeds. `fabricated recipe check` confirms the
schema and pins, `recipe run` runs it through the `recipe` stage by events
and writes a sealed `fabricate.recipe-result.v1` report (verdict, pins,
machine profile and tier, per-step timings; no paths or host names), and
`recipe verify` checks a report against its recipe (tamper-evident, not
authenticated: reproduce by re-running). The example is
[`recipes/baseline-cpu-only`](../recipes/baseline-cpu-only/); see
[F12](flow/F12-recipes.md) and [recipes.md](recipes.md).

**Usable v1.** Quickstart, docs, single-host notes, and a honest
description of what is proven. A new operator can install the app, run the
wizard, onboard a repo, and complete one ticket from the GUI.
**Exit:** that path is flow-tested on a supported machine. v0.1.0 was
released publicly on 21 December 2026.
**Status (2026-12-03):** the docs side that needs no GUI is built. The
[quickstart](quickstart.md) takes a fresh clone to a ticket through spec lint,
grill, code, gate and merge with the scripted coder, reviewer and forge, and a
review packet and decision; it is run by `scripts/quickstart.sh` and the
[F15](flow/F15-quickstart.md) flow, and was run by hand on a fresh clone.
[proven.md](proven.md) says, per feature and flow, what is proven, how and
what is not. The watchdog also reports orders waiting in a lane with no worker
running. The desktop app is built (Tauri v2, see [gui.md](gui.md)); a
clean-machine run of the usable-v1 exit (install, Wizard, onboard a repo,
complete one ticket from the GUI) has not yet been recorded.

## 8. Open decisions for Tom

The licence is **MIT** (3 December 2026), the same as the public
[Portage](https://github.com/tomtom87/Portage) repository, with copyright
held by Tom Whitbread. That is no longer an open question.

Still open:

1. **When to make the repository public.** Decided: the repository was made
   public on 21 December 2026 and v0.1.0 was released. A secrets scan and a
   third-party licence check were run on 2026-12-03; the record is
   [release-readiness.md](release-readiness.md). Those two checks found no
   secrets and no licence incompatibility with MIT distribution.
2. **GUI stack lock.** Decided: Tauri v2 on the Rust core was chosen and
   built (s45, [gui.md](gui.md)).
3. **Telemetry default and fields.** Opt-out anonymous heartbeat and
   performance stats are agreed in principle. Confirm the default and the
   exact fields before any collection ships. Code and repo details are
   never in scope.
4. **Forges in v1.** GitHub first is the natural start, because that is
   where this repo and the lessons come from. The forge adapter is already an
   interface (`Forge`, [merge.md](merge.md)) so others can follow; whether
   v1 also ships more than GitHub is unset.
5. **System 1 packaging.** v1 must support a local-hosted Jev-style
   engine. Whether Fabricate bundles one, or ships an adapter only, is
   unset.
6. **Inflight.** Still a design reference only, with no licence recorded
   as of 28 November 2026. Closer collaboration would be a separate
   decision.

### Distribution target (confirmed by Tom, 2026-12-13)

How Fabricate is installed. The repository is public and v0.3.1 is released
(Linux and Windows CLI archives, and Linux desktop bundles); the macOS
Homebrew tap remains a template and unpublished.
The packaging config and scripts for these channels were prepared in s49
(see [packaging.md](packaging.md)): Tauri `.deb`/`.rpm`/`.AppImage` bundle
config, the headless Linux `install.sh`, the release tarball builder, the
Homebrew formula template, `cargo-binstall` metadata, and a standalone
`fabricate-watchdog` binary.

| Platform | Channel |
|---|---|
| macOS | Homebrew tap |
| Linux desktop | `.deb`, `.rpm` and `.AppImage` assets on GitHub Releases |
| Headless Linux servers | a one-line `curl` install script, and the `cargo-binstall` path |

Deferred until there is regular upgrade demand: custom APT and RPM
repositories, and winget.

The working name is **Fabricate**, matching this repository. "Fabric" was
an earlier alternative and is not used here unless Tom reopens it.

## 9. Out of scope for this slice

- A Rust or Tauri implementation, beyond mentioning the intended layout.
- Choosing or changing repository visibility (out of scope for that slice;
  the repository was private then).
- Publishing, tagging a release, or adding a docs site (out of scope for that
  slice).
- Extracting or copying code from Thicket, inflight, or graph-review.
- Enabling telemetry.
- Any change to Thicket production, staging, queues, or pipeline controls.
Added 2026-12-14: multi-project support, first cut (s31, [mcp.md](mcp.md)): a user-level project registry (projects.toml) listing projects {name, config}, `fabricated projects [list | add | remove | use]`, a global `--project <name>` alternative to `--config`, the MCP tool `list_projects` and an optional `project` argument on `project_status`, `code_graph` and `get_config`. Gap: no daemon multiplexing yet (one daemon per project).
Added 2026-12-15: registry edit tools and audit (s32, [mcp.md](mcp.md)): MCP tools `add_project`, `remove_project` and `use_project` (each with `dry_run`; twenty-one tools, eight resources), reusing the `projects.rs` edit pipeline; every registry edit from the CLI or MCP that writes records a `projects.changed` event in the affected project's inbox via the shared `config_edit::emit_audit` helper; `projects add` canonicalizes the config path. Gaps: no daemon multiplexing yet (one daemon per project); resources are not project-aware.
Added 2026-12-15: project-aware resources (s33, [mcp.md](mcp.md)): every `fabricate://` resource accepts an optional `?project=<name>` query resolved through the shared `project_config` helper (one resolution path, same as the tool `project` argument); an unknown project, unloadable config or malformed query is `-32602`; `resources/templates/list` advertises `<uri>{?project}` per resource. Tool and resource counts unchanged (twenty-one, eight). Gap: no daemon multiplexing yet (one daemon per project).
Added 2026-12-15: plugin toggles (s34, [mcp.md](mcp.md)): MCP tools `enable_plugin` and `disable_plugin` (each with `name` and `dry_run`; twenty-three tools, eight resources) and `fabricated plugins enable|disable`, one `set_plugin_enabled` over the shared `apply_edit` pipeline (comments kept, whole-file re-validation, atomic write, `config.changed` audit). Toggling to the current state is a no-op that writes nothing and records no event; an unknown name is an error. Registry only: installing or executing plugins stays out of scope.
Added 2026-12-15: multi-project error polish (s35, [mcp.md](mcp.md)): resources/read `?project=` errors and the `project` tool errors of `project_status`, `code_graph` and `get_config` now carry `data.reason` (`unknown_project`, `config_unloadable`, and `bad_query` for malformed resource queries) plus `data.project`, built by one shared helper; the codes and messages are unchanged. The `?project=` value is percent-decoded; a malformed encoding is `-32602` with `bad_query`. Tool and resource counts unchanged (twenty-three, eight). Gap: no daemon multiplexing yet (one daemon per project).
Added 2026-12-15: registry error reason (s36, [mcp.md](mcp.md)): when the project registry file itself cannot be read or parsed (or cannot be located), the `project` tool errors of `project_status`, `code_graph` and `get_config` and the resources/read `?project=` errors now report `data.reason` `registry_unreadable` instead of `config_unloadable`, via the new `ResolveError::RegistryUnreadable` variant and `projects::load_checked`, through the same shared `data` helper; codes and messages are unchanged. `fabricated --config <path>` no longer reads the registry at startup, so a broken registry cannot stop a server started with an explicit config. Tool and resource counts unchanged (twenty-three, eight). Gap: no daemon multiplexing yet (one daemon per project).
Added 2026-12-15: portfolio view (s37, [mcp.md](mcp.md)): `list_projects` takes an optional `include_status` (default false); when true each project carries a compact `status` (factory, ticket counts, open tickets per stage, overdue ticket ids, attention count, coverage percent) from one summary function, `project_view::summarize`, over the `project_status` result; a project whose config will not load gets `status: null` plus `error.reason` `config_unloadable` and the call still succeeds. New CLI `fabricated projects status` prints the same as a table, `--json` as JSON. Read-only: `project_status` and the ticket view attach to the inbox (`Inbox::attach`) instead of creating it, so a missing `state_root` is never created. Still one daemon per project. Tool and resource counts unchanged (twenty-three, eight).
Added 2026-12-15: distinct status failure reason (s38, [mcp.md](mcp.md)): in the portfolio view (`list_projects` with `include_status: true` and `fabricated projects status`), a project whose config loads but whose status summary fails now reports `error.reason` `status_failed` (new `projects::REASON_STATUS_FAILED`) instead of `config_unloadable`; `config_unloadable` remains for a config that does not load. The failed-entry shape (`status: null` plus `error`) is written by one helper. Tool and resource counts unchanged (twenty-three, eight). Gap: no daemon multiplexing yet (one daemon per project).
Added 2026-12-17: multi-project daemon multiplexing, first cut (s39): `fabricated --all-projects run` runs every project in the registry (read once at startup through `projects::load_checked`, in registry order) in one daemon process. New module `crates/fabricate-daemon/src/multiplex.rs` reuses the single-project machinery: each project gets its own `Dispatcher::open` (its own config, inbox, state root and writer lock), one `notify` watcher watches every project's `inbox/events/`, and each event file goes to the dispatcher whose events dir holds it, through the same `handle_event` as `run`. Event-driven: it blocks on the watcher channel, no timers. Every output line a project produces carries `"project": <name>`; a final `{"status":"ready","projects":[...]}` line lists them. Startup is all-or-nothing: an empty registry, an unloadable config, two projects sharing one state root, or a project whose writer lock is held (for example by a standalone daemon) fails with the project named, and locks already taken are released. `--all-projects` cannot be combined with `--config` or `--project` and works only with `run`. Single-project `run` output is unchanged. Tool and resource counts unchanged (twenty-three, eight). Gaps for s40: the registry is not re-read, so projects added or removed later (including `projects.changed`) need a restart; no multiplexed `control` socket or `webhook` routing; `mcp` still serves one project per process; a project that fails to start stops the whole daemon rather than being skipped and reported; no signal-driven graceful shutdown (stopping is killing the process, as for `run`); state roots are compared after canonicalization only when they already exist.

Added 2026-12-17: live registry reload in the multiplexed daemon (s40): `fabricated --all-projects run` watches the registry file's directory (`projects.toml`, or the path in `FABRICATE_PROJECTS`) with the same single `notify` watcher that watches the project event dirs, so it stays event-driven with no timers. The directory is watched rather than the file because registry edits write a temp file `.<name>.tmp` beside it and rename it over; a bare relative registry name is treated as the current directory, and both sides are canonicalized before comparison. When the registry file or its temp file is created, modified or removed, the daemon re-reads the registry with `projects::load_checked`. If it cannot be read or parsed, it prints `{"status":"registry_reload_failed","error":...}` and keeps every running project. Otherwise it diffs the new entries against the running projects by name. Removals go first: a project that is gone, or whose config path changed, is unwatched, its `Dispatcher` is dropped (releasing its writer lock), and `{"status":"project_removed","project":...}` is printed. Then each new project, in registry order, is loaded, checked for a state-root collision with the running projects, opened with `Dispatcher::open`, added to the watcher, and started with the same probe, reconcile and drain sequence as at startup (which also dispatches events already queued in its inbox), and `{"status":"project_added","project":...}` is printed. A project that cannot be added (unloadable config, shared state root, held writer lock, watch failure) prints `{"status":"project_add_failed","project":...,"error":...}` and the other projects keep running. A project whose config path changed is removed and then added under the same name. A rewrite that changes nothing prints nothing (idempotent). An empty registry while running removes every project rather than stopping the daemon. The `projects.changed` audit event is not a second trigger; the file watch is. Seven new flow tests in `tests/flow_multiplex.rs`. Tool and resource counts unchanged (twenty-three, eight). Gaps for s41: no multiplexed `control` socket or `webhook` routing; `mcp` still serves one project per process; a project that fails at startup still stops the whole daemon; no signal-driven graceful shutdown; state roots are compared after canonicalization only when they already exist; if the registry's directory does not exist at startup it is not watched, so a registry created later needs a restart; editing a running project's own `fabricate.toml` in place (same path) is not picked up by a registry reload, only by that project's `config.changed` event.
Added 2026-12-17: multiplexed webhook listener (s41, [webhook.md](webhook.md)): `fabricated --all-projects webhook [--listen <addr>]` runs one loopback listener (default `127.0.0.1:8787`) for every registered project. `POST /webhook/<project>` (the project segment may be percent-encoded; a query string is ignored) routes the delivery to that project; the registry is re-read on every request through `projects::load_checked` and `projects::resolve_checked`, so additions and removals take effect immediately. Responses reuse the single-project webhook's statuses (202, 204, 401, 400, 411, 413, 405 with `Allow: POST`). An unknown project is 404 `{"reason":"unknown_project"}`, a path that is not `/webhook/<project>` is 404, an unreadable or invalid registry is 503 `registry_unreadable`, a project whose config does not load is 503 `config_unloadable`, a project with no usable `[webhook] secret` (or `seen_limit` 0) is 503 `webhook_unconfigured`, and an inbox that cannot be opened is 500; every error body is JSON and the listener keeps running. A non-POST is answered 405 before the route is looked up, as the single-project listener does. DRY: one shared `deliver` (content-length, HMAC verification, parsing, de-dup, inbox write), one `respond_head` and one `accept_loop` in `webhook_server.rs` serve both listeners, and one `webhook_secret` resolves the secret for both; `mcp::percent_decode` is reused for the project segment. A project's own `[webhook] path` and `[webhook] listen` are ignored by the multiplexed listener; it uses the default read timeout. `--all-projects` still cannot be combined with `--config` or `--project`, and other subcommands are rejected with the usage text. `--listen` is only accepted with `--all-projects webhook`. Startup does not fail on a missing or invalid registry. No timers beyond the existing per-connection webhook read timeout. Six new flow tests in `tests/flow_webhook_all.rs`. Tool and resource counts unchanged (twenty-three, eight). Gaps: no multiplexed `control` socket; `mcp` still serves one project per process; a project that fails at startup of `--all-projects run` still stops the whole daemon; no signal-driven graceful shutdown.

Added 2026-12-17: concurrent edit safety (s42, found by the wrap-up break test against the release binary): 12 concurrent `fabricated projects add` runs failed 4-10 of 12 with `cannot write registry ...: No such file or directory`, and 12 concurrent `plugins add` on one `fabricate.toml` reported 4 successes but kept only 3 plugins (a silent lost update). Two causes: `atomic::write_bytes_atomic` and `write_json_atomic` shared one fixed temp name `.<file>.tmp`, and the registry and config edit pipelines did read, modify, write with no lock. Fix: every atomic write now uses a temp file `.<file>.<pid>.<n>.tmp` unique per process and call (removed again if the write or rename fails), and `write_json_atomic` delegates to `write_bytes_atomic` (DRY). A new `atomic::lock_for_edit` takes a blocking exclusive advisory `File::lock` on the sibling `.<file>.lock`; `projects::edit_registry` and `config_edit::apply_edit` hold it for the whole read, edit, validate and write, so every registry edit (CLI and MCP `add_project`, `remove_project`, `use_project`) and every config edit (`set_config`, `config set`, plugin add, remove, enable and disable) serializes across threads and processes. `dry_run` takes no lock and creates nothing. The multiplexed daemon registry watch accepts the new temp names (`.<file>.*.tmp`) and ignores the lock file. No timers (the lock blocks; there is no retry loop). Three new tests in `crates/fabricate-core/tests/concurrent_edits.rs`. Tool and resource counts unchanged (twenty-three, eight). Gap: the lock files `.projects.toml.lock` and `.fabricate.toml.lock` stay beside the files they guard; if `fabricate.toml` lives inside a git checkout, ignore `.fabricate.toml.lock` there.

Added 2026-12-17: edit lock files moved out of repo and config directories (s43): s42 left `.projects.toml.lock` and `.fabricate.toml.lock` beside the files they guard, which pollutes a git checkout when `fabricate.toml` is tracked, and edits through a symlink took a different sibling lock and replaced the symlink instead of its target. Now `atomic::lock_path_for_edit` places the lock in `$XDG_RUNTIME_DIR/fabricate/locks` when `XDG_RUNTIME_DIR` is set and non-empty, otherwise in `<temp dir>/fabricate-locks` (created on demand), named `<sha256>.lock` of the normalized absolute target path (the existing `sha256` helper; no new dependency). Normalization canonicalizes the target when it exists, otherwise canonicalizes the nearest existing ancestor and appends the remaining components with `.` and `..` resolved lexically, so relative, dotted, symlinked and not-yet-created spellings of one file map to one lock. `atomic::lock_for_edit` remains the one shared helper used by `projects::edit_registry` and `config_edit::apply_edit`; dry runs take no lock and create nothing. `atomic::write_bytes_atomic` renames its temp file over the normalized target, so an edit through a symlink updates the target. Six new tests in `crates/fabricate-core/tests/lock_location.rs`; the s42 concurrent edit tests still pass. Lock files are left in the lock directory (small, one per edited file). Tool and resource counts unchanged.
Added 2026-12-18: multi-language code graph (s44, [mcp.md](mcp.md)): `code_graph` / `fabricated graph [--modules]` parse Python, JavaScript/TypeScript and Go alongside Rust and merge polyglot repos into one graph, with a new `languages` field. Nested Rust roots such as `src-tauri/` are found when the checkout root has no `Cargo.toml`. Shared walker with standard ignore rules, one extractor per language (`crates/fabricate-core/src/lang_graph/`), shared package/module level helpers. Rust output is unchanged. Repos with no supported source give `no supported source files in ...`. Twelve new tests in `crates/fabricate-core/tests/code_graph_lang.rs`. Tool and resource counts unchanged (twenty-three, eight). Gaps: the parsers are line-based (no full syntax trees); JS path aliases (`tsconfig` paths), Python namespace packages without `__init__.py`, and cross-language edges (for example Tauri `invoke`) are not modelled.
Added 2026-12-18: Hardware & Onboarding Wizard in the desktop GUI (s46, [gui.md](gui.md)): new Wizard tab with Hardware probe, Onboard a repo (dry-run preview or real onboarding that writes a minimal fabricate.toml and registers the project, rolling back on failure) and Readiness check (eight read-only checks with an overall verdict). Headless functions gui_api::probe_hardware, gui_api::wizard_check and gui_api::onboard_repo reuse the existing hardware, tier, machine, wizard, readiness, inbox and registry code; Tauri commands gui_probe_hardware, gui_wizard_check and gui_onboard_repo only forward (17 commands). UI helpers probeModel, checkModel and onboardModel are unit-tested; zero timers, zero network URLs.

Added 2026-12-18: GUI polish and CLI parity (s47, [gui.md](gui.md)): the desktop GUI defaults to dark mode with a persisted Light/Dark toggle, every user-input flow (Add project, Open ticket, Add plugin) uses one reusable accessible modal, Factory Floor and Review & Gates link repositories, issues and pull requests on GitHub, and the Config tab is a structured form grouped by section from new `get_config` field metadata (`config_edit::config_form_fields`) with dry-run preview and save. New CLI `fabricated tickets` and `fabricated ticket <id>` return the same JSON as the MCP `list_tickets` and `get_ticket` tools. New gui_api/Tauri commands `list_tickets`, `get_ticket`, `open_ticket`, `add_plugin`. Zero timers, no new dependencies.
Added 2026-12-24: the v0.2 merge train ([merge.md](merge.md)): a lane with `stage = "merge-train"` keeps a serialised queue of approved pull requests, merged one at a time in queue order — each head is rebased onto the latest base and pushed, and the CI gate (`ci.passed` for the head's recorded SHA) must pass before the merge through the forge; after a merge the head's linked issue is closed (a failed close is recorded and never undoes the merge), and the optional `[deploy]` hook runs before the next head is prepared. The queue and the last deploy result surface read-only in the project status (`project_status`'s `merge_train`), the plain-text `fabricated projects status` table (a new MERGE_TRAIN column, `<queued>/<head or ->/<ok|failed|->`), the Plant Manager packet and the desktop app's Factory Floor. Event-driven: no timers, no polling, no sleeps.
