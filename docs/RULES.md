# Fabricate defaults

These are the locked defaults for a Fabricate factory, and for work in this
repository. They are the reusable engineering rules learned on Thicket,
stripped of product-specific catalog and ingest policy.

Everyone working in a Fabricate-managed repo, and everyone building
Fabricate itself, reads this file first. If this file and a chat instruction
conflict, ask the operator. Changes land only by pull request.

## 1. Event-based system

The factory is **event-driven**. Work starts because a state changed: a spec
was written, a plan was grilled, a pull request opened, CI finished, a
ticket was reset, idle was entered, a deploy landed. An event dispatcher
routes that work.

**Inside the factory, none of:** timers, cron lines, polling loops, `sleep`
loops, "after N minutes" thresholds, retry timers, or wall-clock kills of
idle or coder work.

**Only truly external schedules may be time-based:** backups, a nightly
full check, housekeeping such as log rotation, and a watchdog that flags
jobs which have run far too long or events that never arrived. Those sit
outside the factory core.

Any timer found in the factory core is a bug: name it, and spec its event
replacement. A spec or plan that proposes a timer is rejected, whoever
wrote it. Ask "what event tells us this?"

## 2. Roles

- **Planning and coding are separate jobs.** Specs and plans are written,
  then grilled, then coded. The coder does not invent the spec in the same
  turn as the implementation.
- **Whoever picks up a change owns its design**, but follows this file.
- **A failed spec check goes back for a re-spec**, not into a coder retry
  loop.
- **Test-only tickets and pull requests are labelled** (for example
  `canary`) and are never counted as product progress.

Frontier subscription tools (Claude, Grok Build, Codex, Gemini) may act as
the interactive Plant Manager — review and check-in — through their official
CLIs. They are not a substitute for the event-driven factory loop, and they
are not used as unattended billed API loops.

## 3. Definition of done

Done means **merged, deployed or otherwise made live, wired end to end, and
verified with the flow test**. Code written, a pull request opened, or a
spec queued is not done. Report that as in progress, and say what is left.

The flow test is the definition of done for the factory itself. Every
incident adds a scenario.

## 4. Validate before reporting

- Validate plans against real data and real logs, not assumptions.
- Every new path has a check. Every incident gets a flow-test scenario.
- Re-run the actual check and show its output. Never assume a fix worked.
- Trace trigger → handler → effect: the event was emitted, the dispatcher
  routed it, the job ran, and state changed.
- If an earlier claim was wrong, correct it promptly, in the same channel,
  and by pull request if it landed in docs.

## 5. Spec size: one change per slice

A slice must fit what the local coder can finish on the first try.

- **One logical change per spec:** one behaviour, one acceptance test that
  asserts trigger → handler → effect, and a **named wiring owner**. Wiring
  is its own spec and is never implied.
- **Edit at most two non-test code files.**
- **List at most seven files in the spec**, counting tests. Guard tests
  (related tests that must keep passing) may be listed without counting
  against that limit.
- A spec that needs more than these limits is split before it is queued.
- A spec that fails twice goes back for a re-spec (§2), not into another
  retry.

These limits were measured on 322 first-try local-coder runs (472 runs in
total, 2026-10-14 to 2026-11-03): first-try pass rate was 83% for 1–2 code
files, 72% for 3–4, and 58% for 5 or more. With seven or fewer files
listed, 86% passed; with eight or more, 52% passed, and many of those runs
hit the tool-call limit. The strongest failure signal was the prompt
growing past about 150k tokens.

## 6. Plans are kept

Never discard a rejected plan. Keep it in the repository and revise it.
The record of what was tried, and why it failed the grill, is part of the
work.

Plans are grilled by a **fresh reviewer** before coding starts.

## 7. The repository is the source of truth

Factory state that matters — specs, plans, reviews, lessons, config
references — lives in the repo or in a documented on-disk contract the repo
defines. Do not keep a second unofficial copy of the plan in a chat or a
scratch folder and treat that as canonical.

## 8. Secrets

Never print secrets. Never commit them. Configuration names secrets by
environment variable or by file path, and resolves them at runtime. Example
files may be committed; values may not.

## 9. Lessons

Lessons from incidents and near-misses go in a lessons log in the
repository (`docs/LESSONS.md` once that file exists here). A lesson is not
done until it has a check or a rule that would have caught it.

## 10. Worktrees

Coding work runs in a git worktree, not on the operator's primary checkout.
Fabricate's default worktree command is `git-coworktree`, with a fallback
to plain `git worktree add`. See [PLAN.md](PLAN.md) §3.10.

## 11. Autonomy waits on readiness

A greenfield repo is scaffolded cleanly first. An existing repo gets
benchmarks, smoke tests, and a TDD audit first. Autonomy stays off until
that readiness gate is green.

## 12. Changing these rules

Changes to this file land only by pull request, reviewed by the operator.
