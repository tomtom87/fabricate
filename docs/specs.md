# Specs, plans and the grill

A slice of work is a **spec** (what, and how we will know) and a **plan**
(how). Both are markdown files in the repo being built: `specs/<name>.md`
and `plans/<name>.md` (set `[specs] dir` and `plans_dir` to move them).
Fabricate lints the spec, then grills the plan with a fresh reviewer before
any code is written (RULES.md §5, §6).

## Spec format

```markdown
# close-ticket: Remove a ticket's worktree when it closes
Behaviour: a `ticket.closed` event removes the ticket's worktree.
Wiring: the `ticket.closed` route, owned by this spec
Kind: wiring            (optional: only for a wiring spec)
Depends: none           (or: open-ticket, probe-git)
Files:
- src/worktree.rs
- src/close.rs (new)
- tests/tickets.rs
Guard: tests/worktree.rs

## Tests
Acceptance: tests/tickets.rs::closing_removes_the_worktree
New: tests/tickets.rs::closing_removes_the_worktree
Update: none
```

## Lint rules (`fabricated lint specs/x.md`, and the `spec-lint` stage)

| Rule | What it enforces | Where the limit comes from |
|---|---|---|
| `title` | `# <name>: <title>`, lowercase name | — |
| `behaviour` | exactly one `Behaviour:` line; two means split | RULES.md §5 |
| `files` | `Files:` entries, each a real path (no bare `-`) | Thicket spec_lint lesson |
| `code-files` | at most **2** non-test code files | Measured: first-try pass 83% at 1–2 code files (n=217), 72% at 3–4 (n=47), 58% at 5+ (n=12) |
| `listed-files` | at most **7** listed files; guard tests are free | Measured: 86% pass with ≤7 listed (n=221), 52% with ≥8 (n=31) |
| `wiring-size` | a `Kind: wiring` spec has ≤1 code file and ≤3 listed | **Fabricate default, not measured**: wiring is its own spec and the smallest kind |
| `acceptance` | exactly one `Acceptance: file::test`, in a test file listed in `Files:`, and **failing first**: on `New:`, or an `Update:` marked `(fails first)` | RULES.md §5 |
| `tests` | a spec with code has `New:` and `Update:` lists (`none` allowed) | Thicket spec_lint lesson (#533-g) |
| `wiring` | `Wiring:` names who reaches the new code, or says `none` | Thicket #1071 lesson |
| `timer` | no timer proposals (`every 5 minutes`, `after 30 seconds`, cron, sleep, polling); a negated line (`no polling`) is fine | RULES.md §1 |

The measured numbers are 322 first-try local-coder runs on Thicket (472 runs
in total, 2026-10-14 to 2026-11-03). The limits are configurable under
`[specs]` (`max_code_files`, `max_listed_files`, `max_wiring_code_files`,
`max_wiring_listed_files`).

## Plan format

```markdown
# Plan: close-ticket
Spec: specs/close-ticket.md
Author: planner

## Steps
1. Write tests/tickets.rs::closing_removes_the_worktree; it fails first.
2. Add remove_worktree to src/worktree.rs; the test passes.
```

Fabricate appends a `## Grill history` section. Leave it at the end; the
reviewer never sees it.

## The grill (the `grill` stage)

Each `plan.saved` is one round, in this order:

1. **Static checks against the real checkout** (fail fast; the reviewer
   does not run): the spec lint; `Files:` entries that are missing, or
   marked `(new)` but already there; an acceptance test that already
   exists (it cannot fail first); a `Depends:` spec that is not written; a
   file the plan touches that the spec does not list; a timer in the plan;
   an `Author:` who is the configured `reviewer_name`.
2. **Size budget.** The prompt is estimated at four bytes per token over
   the spec, the plan and every listed file. Over `max_prompt_tokens`
   (default 150,000) the plan is reported `plan.oversized` and **not sent**,
   rather than left to time out. That default is measured too: on Thicket,
   runs whose prompt grew past about 150k tokens passed 36% of the time
   (n=47) against 71–90% below it, and half ended at the tool limit. Not
   counted as a round.
3. **A fresh reviewer.** `[grill] reviewer` is run as a new process for
   every round, in the checkout, with the review prompt, the spec and the
   plan on stdin, and **no earlier objections**. It prints `{"pass": bool,
   "objections": [..]}`. `pass` with objections is a fail. A reviewer that
   crashes or prints no verdict is `plan.reviewer.failed`, and does not
   burn a round.

A failed round is **kept**: the round and its objections are appended to the
plan's `## Grill history` and to `state/plans/<name>.json`, and the plan goes
back as `plan.revise` to be **revised in place**, never discarded. Route
`plan.revise` to a lane with `stage = "plan-writer"` and the plan writer
revises the plan in place, with the objection in the event, and re-saves it
as `plan.saved` for another round — an unattended run never stalls on a
failed round. After `max_rounds` failed rounds (default 2) it is
`plan.escalated`. An escalated plan is `plan.blocked` until its spec changes
(a re-spec), which starts the rounds again; the old rounds stay in the
history.

## Events and lanes

Nothing runs on a clock. `spec.saved` and `plan.saved` route to lanes like
any event; a lane with `stage = "spec-lint"` or `stage = "grill"` runs that
stage when one of its jobs is claimed, announces the result, and finishes
the job. A one-slot grill lane reviews one plan at a time.

| Stage | Result events |
|---|---|
| `spec-lint` | `spec.linted`, `spec.rejected` (with `findings`) |
| `plan-writer` | `plan.saved` (a fresh plan from `spec.linted`, or a plan revised in place from `plan.revise`), `plan.write.escalated` (with `findings`) |
| `grill` | `plan.approved`, `plan.revise`, `plan.escalated`, `plan.oversized`, `plan.blocked`, `plan.reviewer.failed` (with `objections`, `round`, `tokens`, `reason`) |

Route those on in `fabricate.toml`, for example `spec.linted` and
`plan.revise` to the plan-writer lane, `spec.rejected` to the planner lane,
`plan.approved` to the coder lane, `plan.escalated` to an operator lane. See
`crates/fabricate-daemon/tests/flow_spec_grill.rs` for a full config.

When a plan is approved or re-saved, its stale `plan.revise` and
`plan.escalated` jobs on the stageless `operator` lane are cleared: the
`plan.approved` or `plan.saved` event (matched by its `plan` payload)
removes those jobs before the event is routed or rejected, so an approved
plan does not leave its superseded revisions waiting for an operator. Jobs
for other plans, other lanes, or other kinds are untouched, and a freed
slot is filled through the normal scheduler.

## Not built yet

- Fabricate does not write specs or plans, or commit them: a planner does
  that (coder harness). The grill edits the plan's history section in the
  working tree; committing it is the planner's or steward's job.
- The reviewer runs in a worker process (`fabricated work grill`, see
  [workers.md](workers.md)), so a slow one holds only its own lane. An
  outside watchdog (RULES.md §1) is what flags one that never returns.
- A forge issue source exists outside the spec stage: `fabricated issue N` reads a GitHub
  issue through `gh` and opens its ticket, and `fabricated webhook` lands signed GitHub
  deliveries as `forge.*` events ([webhook.md](webhook.md)). `fabricated open` is still the
  manual way to make a ticket.
