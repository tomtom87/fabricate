# What is proven, and what is not

An account of what has been shown, how, and what has not. It claims no more
than the tests and runs behind it, and each limit below is as real as each
result. If this page and the code disagree, the code is right and this page is
a bug.

## The ground rules of the evidence

- **One machine.** Every test and stress run so far was on one Linux box
  (Debian 13, x86_64, 8 cores, ext4, git 2.47.3, Rust stable). Nothing has been
  run on macOS or Windows, on a copy-on-write filesystem (btrfs, XFS, APFS), or
  on another git version. The worker and watchdog code is Unix-only.
- **One issue went from the forge to a pull request with Qwen at every model step**
  (issue #4, 2026-12-11: planner, plan writer, grill reviewer, coder; spec and plan
  each needed two attempts; the pull request was answered by a fake `gh` and the
  remote was a local bare repository). See
  [qwen-coder.md](qwen-coder.md#one-issue-end-to-end-with-qwen-writing-the-plan-too-issue-4-2026-12-11).
- **One real pull request, end to end, on the real forge** (issue #5, 2026-12-13,
  [tomtom87/fabricate](https://github.com/tomtom87/fabricate), then private): a real
  `fabricated issue 5` read the issue with real `gh`; real Qwen planned, wrote the plan, reviewed
  it (grill approved on round 1) and coded it; the gate (acceptance, spec-conformance,
  blast-radius, `scripts/check.sh`) passed; the merge stage pushed `fabricate/GH-5` to the real
  remote and opened [PR #6](https://github.com/tomtom87/fabricate/pull/6) through the real
  GitHub adapter, as `Tom <tom@gript.co.uk>`. The diff (3 files, +47 -13) makes
  `issue_source.rs` and `merge.rs` build the `RepoRef` through `RepoRef::from_config`; the acceptance
  test fails on the old sources and passes on the new. Merged as `73f2689` (code commit `0762fdb`);
  issue #5 closed. Coder attempt 1 stopped at the test-first check (the first test
  passed before coding) and attempt 2 passed; no Rust was hand-written. Limits: one small
  refactor; the Plant Manager review was requested (`pm.review.requested`) but no decision was
  recorded and no comment was posted, so the merge was done by the operator, not by a Plant Manager
  decision.
- **Earlier real-model runs, planner and coder.** The planner run is in the
  [same page](qwen-coder.md#the-planner-and-one-issue-end-to-end-2026-12-10): one
  issue, one spec that passed lint first time, coded and gated; the plan was
  written by hand and the grill reviewer was a script.
- **First real-model run, coder only (2026-12-10 earlier).** On 2026-12-10 Qwen Code coded one trivial
  ticket inside Fabricate end to end ([qwen-coder.md](qwen-coder.md)): attempt 1
  failed at `tdd` (a bash test run by `sh`), attempt 2 passed. Everywhere else a
  coder, a plan reviewer or a System 1 engine
  would be, the tests (and the [quickstart](quickstart.md)) use a script.
- **`gh issue view` has been run once for real** (2026-12-10, one issue in the
  then-private repository, plus one missing-issue error).
- **The real forge has been run twice, including the `[merge] token` path.**
  The tests and the quickstart use a fake `gh`. On 2026-12-03 the merge stage
  was run against the real `gh` 2.103.0 and the then-private repository
  `tomtom87/fabricate`: it pushed a throwaway branch and opened pull request
  #1 (inherited `GH_TOKEN`, no `[merge] token`), then pull request #2
  (`[merge] token` naming a secret file, with the process environment holding
  only a sentinel that cannot authenticate). Both were closed without merging
  and their branches deleted. What real `gh` printed matched what the fake
  assumed; on #2 the child `gh` saw the referenced file as `GH_TOKEN`. The
  adapter needed no change ([forge-probe.md](forge-probe.md)). That is one
  repository (this token cannot create a scratch repo), one token type, one
  `gh` version and one platform, and the coder that made the commits was a
  script. The env-reference form of `[secrets]` was not run against the real
  `gh`.
- **Fabricate has never driven a review CLI.** By design it does not run Claude,
  Grok Build, Codex or Gemini. The Plant Manager is tested as far as the
  packet, the briefing and the recorded decision. That the briefing is any
  good for those tools is untested.
- **Real processes, not mocks, for the flows.** The F-scenarios start the real
  `fabricated` binary (the daemon, and `work` processes), use real git and real
  worktrees and a local bare remote, and wait on events, not on time. The
  scripts they run are the stand-ins above.
- **The stress runs find races, not bugs in the design.** A "200 runs, 0
  failures" line means the suite, run 200 times with 8 in parallel on that one
  machine, did not flake. It is evidence against a race in the tests and the
  code they reach. It is not evidence about other machines, other load, or
  paths no test takes. They are recorded in [flow/stability.md](flow/stability.md).
- **Counts** (at the time of writing): 358 tests in `fabricate-core`, 86 in
  `fabricate-daemon` (the F-scenarios), 15 in `fabricate-watchdog`.
  `cargo test --workspace` and `scripts/check.sh` are the truth, not this line.
- **CI is not on.** The workflow is in [docs/ci/](ci/README.md) and waits for a token
  permission. Checks run locally through `scripts/check.sh` (format, clippy
  with warnings denied, all tests).
- **Secrets and licences, once.** On 2026-12-03 a gitleaks 8.30.1 and
  trufflehog 3.100.1 scan of all 90 reachable commits (including the closed
  probe PRs) found no secrets, and a `cargo license` inventory of the lockfile
  found no GPL/AGPL or unlicensed crate. The record, and the limits of that
  claim, are in [release-readiness.md](release-readiness.md). The
  repository was made public with the v0.1.0 release on 21 December 2026.
- **The no-timers rule** ([RULES.md](RULES.md) §1) is checked by a source scan
  (`crates/fabricate-core/tests/no_timers.rs`) of every crate's `src/` that fails
  on a known sleep, interval, timeout or poll call, with one named exception
  (the stopwatch for the wizard's benchmarks). It catches those names, not
  every way to wait. A scan is a guard, not a proof; the flows add that daemons and
  workers do their work when an event arrives with nothing to wake them.
- **Nothing is collected or sent.** There is no telemetry at all. What it
  would collect, and whether it is on by default, is Tom's open decision.

## By feature

| | Proven | How | Not proven, or not built |
|---|---|---|---|
| **Daemon core** | Events land in an inbox by atomic rename, are validated, routed (exact kind, then longest glob) onto lanes with slots; jobs are claimed and finished; one writer of lane state; secrets are referenced, not stored. Added 2026-12-11: a forge webhook source (`fabricated webhook`, signed GitHub deliveries land in the inbox as `forge.*`) and a control channel (`fabricated control`, a local Unix socket whose JSON-line commands emit events or open and close tickets) | unit tests, [F1](flow/F1-event-routed.md), [F2](flow/F2-job-lifecycle.md), [F3](flow/F3-single-writer.md), [F18](flow/F18-webhook.md), [F19](flow/F19-control.md), the no-timers guard | the webhook has **had no real GitHub delivery** (tests sign and POST their own requests over a raw socket), is **loopback-only plain HTTP** (GitHub needs a reverse proxy or tunnel in front), **skips a redelivered `X-GitHub-Delivery` id** (remembered under the state root; a crash between writing the event and recording the id can still duplicate one event, and a missing or unsafe id is not de-duplicated), and **a stalled connection is closed after a read timeout** (`[webhook] read_timeout_ms`, default 30 s; added 2026-12-13, Tom's approved exception to the no-timers rule at the HTTP listener boundary only, the daemon core stays timer-free; the timeout is per read, so a client that trickles bytes can still hold its thread); F18 drains by hand, not through a running daemon (a webhook delivery through a live daemon is shown in F20); F19's `open` reaches a live daemon on its own (item 5), while its `emit` test drains by hand; the control socket is Unix only and has no authentication beyond 0600/0700 file modes; behaviour at large inboxes or long uptimes (nothing ran for days); power-loss durability (writes are atomic renames, no fsync story is tested) |
| **Desktop shell** | Tauri v2 desktop app with Factory Floor, Review & Gates, Code Graph, Config & Plugins, Wizard and remote daemon connections (see [gui.md](gui.md)) | | macOS and Windows builds; live push updates (refresh is on user action) |
| **Hardware wizard** | `fabricated wizard` profiles CPU, RAM and disk with fixed work, detects a GPU through `nvidia-smi` or `system_profiler` output, runs the flow check and a canary through the real worktree, coder and merge code into a scratch remote, writes a pass or fail report | [F10](flow/F10-wizard.md), core tests with fake GPU tools | a GPU benchmark; AMD or Intel GPUs on Linux; Windows; the tier thresholds are defaults, not measured. Never run on a machine with a GPU |
| **Worktrees** | Opening a ticket makes a worktree on `fabricate/<ticket>`; closing removes it and keeps the branch; a dirty tree is refused; the backend (plain or `git-coworktree`) is chosen from git version and filesystem and recorded | [F4](flow/F4-ticket-worktree.md), [F5](flow/F5-ticket-closed.md), core probe tests | **`git-coworktree` has only been exercised through fake `git`, `cp` and `git-coworktree` scripts**, never the real tool, and never on a copy-on-write filesystem. The plain backend is the only real one run. The desktop Factory Floor shows the pipeline lanes |
| **Specs, plans, grill** | Spec lint (one behaviour, one failing-first acceptance test, file limits, no timers); plan grill: static checks, size budget, a fresh reviewer process per round, revise in place, escalate after two failed rounds, blocked until re-spec; history kept in the plan | [F6](flow/F6-spec-plan-grill.md), core tests | the flow tests use a scripted reviewer, planner and plan writer. One real run, issue #4 on 2026-12-11 ([qwen-coder.md](qwen-coder.md#one-issue-end-to-end-with-qwen-writing-the-plan-too-issue-4-2026-12-11)), had real Qwen as planner, plan writer and grill reviewer, and real `gh` read the issue through the forge issue source (`fabricated issue`). That is one issue and one model; the pull request was answered by a fake `gh` and the remote was a local bare repository; spec and plan each needed two attempts. Added 2026-12-11: an `issue-source` stage turns a `forge.issue.opened` delivery from the webhook into the issue file, `ticket.opened` and `issue.fetched` for the planner (F20). F20 uses signed POSTs from the test, a fake `gh` and a scripted planner; the webhook source has still had no real GitHub delivery. The file-count limits come from 322 runs on Thicket, a different project; they are not measured on Fabricate. |
| **Coder, merge** | An approved plan is coded in its worktree by a command: briefing, test first (the test must fail), end-of-task hooks, TDD hook; failures and rejections go back and are revised in place; after the budget it escalates; the merge stage commits only the spec's files, pushes without force and opens a pull request through the forge adapter; workers are separate processes that run on events | [F7](flow/F7-coder-hooks.md), [F8](flow/F8-merge-pr.md), core tests | **the flow tests (F7, F8) use a coder that is a script writing one line of shell.** One real run, issue #4 on 2026-12-11 ([qwen-coder.md](qwen-coder.md#one-issue-end-to-end-with-qwen-writing-the-plan-too-issue-4-2026-12-11)), had real Qwen code the ticket through the briefing and hooks (one trivial issue, one model, attempt 1); an earlier real Qwen coder run is in the same page. **The GitHub adapter has opened two real pull requests** with the real `gh`, including the `[merge] token` path (probe PRs #1 and #2, both closed unmerged: [forge-probe.md](forge-probe.md)); everything else is fake `gh` and a local bare remote. `Forge::ci_status` reads a pull request head's check runs and commit statuses through `gh api` and folds them into one result (fake `gh` in the forge tests; the real-`gh` read-only probe is gated on `FABRICATE_REAL_GH_REPO`). GitHub only, through `gh`; no other forge; Fabricate does not merge the PR. This token cannot create a repository; the env-reference form of `[secrets]` was not run against the real `gh` |
| **Repo readiness** | Greenfield scaffold (Python, Rust) into an empty directory, and an audit of an existing repo on a throwaway copy of HEAD: language, build, tests, lint, a TDD audit; autonomy stays off until the audit is ready | [F9](flow/F9-repo-readiness.md), core tests that build fixture projects (Python and a Rust crate) | other languages in a flow; mutation testing beyond emptying a file; no limit on benchmark timings (no measured data); no re-audit when the repo changes |
| **Floor view** | the Factory Floor in the desktop app (pipeline lanes, ticket counts, attention banner, coverage bar; see [gui.md](gui.md)) | | live push updates (refresh is on user action) |
| **Plant Manager** | A review packet (spec, plan, grill history, coder attempts, gate results, diff summary, test output) and a briefing are written per ticket and announced on a pull request or an escalation; `pm decide approve\|revise\|respec` records one decision per review and emits the routed event; a revise goes back to the coder and returns for review; a shareable briefing has no local paths | [F13](flow/F13-plant-manager.md), core tests | no review CLI has ever read a briefing; **the decision is posted to the forge only if `[plant_manager] post_decisions = true`** (off by default; added 2026-12-13 with Tom's approval; one plain `gh issue comment` on the pull request or `GH-<n>` issue, shown only with a fake `gh` in the flow tests, never to real GitHub; a failed post is reported and not retried; it is a comment, not a pull request review); redaction of paths is by replacing known prefixes, not a proof that nothing private is in a briefing (the spec and the diff are copied in as they are) |
| **Gates, System 1** | A gate stage checks in order: configured commands, the acceptance test, spec conformance, blast radius, fail-closed LCOV coverage, System 1; each passes, fails or holds with a reason; failures go back to the coder; repeats escalate; a hold is resolved with `fabricated resolve` | [F11](flow/F11-gates.md), core tests | **no System 1 engine is bundled or tested**, only the built-in rule-based adapter and the JSON protocol against a script; LCOV only; blast radius looks at changed files only |
| **Recipes** | One example recipe passes `recipe check`, `run` and `verify` on this machine; a tampered report, a failing recipe and a failed pin are caught | [F12](flow/F12-recipes.md), core tests | **verified on one machine, not "a clean machine"** (the exit asks for that); reports are sealed with a SHA-256 so they are tamper-evident, not signed or authenticated; no model-benchmark recipes; **telemetry not started** |
| **Usable v1** | The no-GUI quickstart is run end to end from a fresh clone and by a flow test; the watchdog finds stuck orders and unserved lanes | [F14](flow/F14-watchdog.md), [F15](flow/F15-quickstart.md), this page | the usable-v1 exit is "install the app, run the wizard, onboard a repo, complete one ticket from the GUI". The desktop app is built and shipped in v0.1.0; a recorded clean-machine run of the full usable-v1 exit from the GUI has not been recorded |

## By flow scenario

Each runs the real binary. "Stress" is the 200-run record in
[flow/stability.md](flow/stability.md) (the commit it was taken on is there).

| Flow | What it shows | Does not show |
|---|---|---|
| [F1](flow/F1-event-routed.md) | an emitted event is routed to a lane and seen as state; an unroutable event is rejected with a reason; a running daemon reacts to the filesystem event | a forge webhook, a remote source |
| [F2](flow/F2-job-lifecycle.md) | a job is queued, claimed into a slot, finished, and the next one claimed, including with a live daemon on events alone | more than a few jobs at once; long runs |
| [F3](flow/F3-single-writer.md) | a second writer is refused at once; a killed daemon leaves no stale lock; `state` is read-only | locking over a network filesystem (an OS file lock may not be honoured there) |
| [F4](flow/F4-ticket-worktree.md) | opening a ticket makes a worktree with the chosen backend and records it; a relative or default config works | the real `git-coworktree` (fake tools only); a copy-on-write filesystem |
| [F5](flow/F5-ticket-closed.md) | closing removes the worktree and keeps the branch; a dirty tree is refused | |
| [F6](flow/F6-spec-plan-grill.md) | spec lint, a failed and revised grill round with history kept in the repo, escalation after two rounds, blocked until a re-spec, an oversized plan never sent | a real reviewer |
| [F7](flow/F7-coder-hooks.md) | the coder harness and hooks, revise in place, escalation; a slow coder in its own process does not hold the factory | a real coder CLI |
| [F8](flow/F8-merge-pr.md) | the merge hooks commit only the spec's files, push without force and open a pull request; rejections go back | a real GitHub (the flow uses a fake `gh`; the real run is the [forge probe](forge-probe.md), not a flow); merging the PR; CI gates |
| [F9](flow/F9-repo-readiness.md) | greenfield scaffold and existing-repo audit, with autonomy off until ready | languages beyond Python and Rust |
| [F10](flow/F10-wizard.md) | the wizard's profile, flow check and canary, as a pass or fail report | a GPU machine; a measured tier |
| [F11](flow/F11-gates.md) | the gate stage: pass, fail back to the coder, hold and resolve, escalate and block | a real System 1 engine; coverage other than LCOV |
| [F12](flow/F12-recipes.md) | recipe check, run and verify on the example; a tampered report refused | a second machine; signed reports; telemetry |
| [F13](flow/F13-plant-manager.md) | the review packet and briefing, decisions routed by config, a revise round trip, an escalation review | a review CLI reading it; posting to the forge |
| [F14](flow/F14-watchdog.md) | a worker killed mid-order is found and its order requeued; a slow worker is reported and left alone; orders waiting with no worker running are reported | Windows; stopping a hung worker (it only reports an order that overruns, and never kills); starting workers |
| [F15](flow/F15-quickstart.md) | the [quickstart](quickstart.md) runs from a fresh checkout to a recorded decision, and every command on the page is run by the script | the stand-ins it uses |
| [F16](flow/F16-planner.md) | `fabricated issue N` (fake `gh`) writes the issue and emits `issue.fetched`; a `planner` lane runs a scripted planner command, lints and retries with the findings, and emits `spec.saved` (then `spec.linted` by the spec-lint lane) or `spec.escalated`; an example factory routes `spec.escalated` to the operator lane, and `fabricated issue` opens the ticket too | a planner's yield on real issues. The flow test is scripted; real Qwen ran as planner and real `gh` read the issue once, in the issue #4 run ([qwen-coder.md](qwen-coder.md#one-issue-end-to-end-with-qwen-writing-the-plan-too-issue-4-2026-12-11)), needing two attempts |
| [F17](flow/F17-plan-writer.md) | a `spec.linted` event becomes a checked plan (header, ticket, author, steps, static checks), revised in place with findings, escalated as `plan.write.escalated`; the grill then approves it | the flow test is scripted; real Qwen wrote and the grill reviewed one plan in the issue #4 run ([qwen-coder.md](qwen-coder.md#one-issue-end-to-end-with-qwen-writing-the-plan-too-issue-4-2026-12-11)), needing two attempts; plan quality on more issues is not shown |
| [F18](flow/F18-webhook.md) | a real `fabricated webhook` process on loopback takes a signed `issues`/`opened` delivery over a raw socket, answers 202 and writes `forge.issue.opened` to the inbox, and a repeated delivery id is 202 with no second event; a client that stalls mid-request is closed after the read timeout (`read_timeout_ms = 200` in the test) and the listener still answers the next signed delivery 202 (spec s11); `fabricated drain` routes it to the operator lane; a bad signature is 401 with nothing queued; a missing secret and a non-loopback listen address are refused | a real GitHub delivery; TLS or a reverse proxy; a running daemon reacting on its own *in this test* (it drains by hand; the live daemon is in F20); a crash between the event and its record (can still duplicate one); a client that trickles bytes just inside the read timeout (the timeout is per read) |
| [F19](flow/F19-control.md) | a real `fabricated control` process takes JSON-line commands over its Unix socket: `emit` lands an event that `drain` routes to the operator lane, `open` leads to the ticket's worktree; a second listener on the same socket is refused and a stale socket file is replaced; the directory is 0700 and the socket 0600; **with a live `fabricated run` daemon beside the listener, `open` over the socket makes the daemon print `ticket_opened` and create the worktree with no `drain`** (spec s10) | Windows or other non-Unix platforms; `emit` and `close` through a running daemon; many clients at once; a client that never sends a newline |
| [F20](flow/F20-issue-webhook.md) | a signed `issues`/`opened` delivery to a real `fabricated webhook` process is routed to an `issue-source` lane, which fetches the issue (fake `gh`), writes `root/issues/1.md`, emits `ticket.opened` for `GH-1` and announces `issue.fetched`; the next drain makes the `GH-1` worktree and the planner lane produces `spec.saved`; another repository or an already fetched issue is `issue.skipped`; a file left without `issue.fetched` is completed by the next delivery (no forge call, one `ticket.opened`); a forge refusal fails the job with no `issue.fetched`; `reopened`/`labeled` deliveries are not routed to the source; **with a live `fabricated run` daemon, live `work issue-source` and `work planner` processes and the webhook listener, one signed delivery reaches `spec.saved` with no `drain` and no `work --drain`** (spec s9; the daemon routes and makes worktrees, the stages run in separate `work` processes) | a real GitHub delivery; a real `gh`; a real model as the planner; the live chain kept up for more than a fraction of a second; the specs lane's stage after `spec.saved` (only routed); a real crash mid-fetch (the half-done states are written by hand and completed by a later delivery with a new id, without a duplicate ticket); a repeated delivery id cannot trigger the completion |

## Things worth knowing that no flow shows

- **A real model has run in this factory once**, on one trivial ticket
  ([qwen-coder.md](qwen-coder.md)); that is the coder only. The loop's shape (hooks,
  retries, escalation, the review) is shown. Its yield on real work is not.
- **Only one kind of ticket has gone through**: a one-line shell function.
  Nothing says how it holds up on a large repository or a slow build.
- **Concurrency is shown at small scale**: one slot per lane in the flows.
  The lane and slot logic is unit tested with more than one slot.
- **Recovery is shown for one failure**: a worker killed mid-order, and a
  daemon killed (no stale lock). Other crashes, a full disk, a corrupt state
  file, and clock changes are not exercised.
- **The watchdog reports; it never kills, and never starts anything.** It
  requeues only an order whose worker is shown dead, and a worker that cannot
  be identified is left alone. A hung process is reported, not stopped.
- **Security has had no review.** Secrets are referenced, not stored, and the
  forge adapter's tests check a token is scrubbed from an error. Nothing has been audited, and a
  coder script runs with the operator's own permissions.
