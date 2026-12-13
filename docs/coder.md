# The coder harness

A lane with `stage = "code"` codes an approved plan in its ticket's
worktree, test first, through hooks. It runs in a worker
([workers.md](workers.md)).

```toml
[coder]
command = ["my-coder-cli", "--flag"]        # any CLI; Fabricate binds to no vendor
test = ["cargo", "test", "--test", "{stem}", "{test}"]   # one acceptance test; exit 0 = pass
max_attempts = 2                            # failures + rejections per spec version

[hooks]
briefing = [["git", "log", "--oneline", "-5"]]            # output goes into the brief
end_of_task = [["cargo", "fmt", "--check"], ["cargo", "clippy", "-q"]]   # fast local lint

[[lanes]]
name = "coder"
slots = 1
stage = "code"

[[routes]]          # also route code.failed and code.rejected to the coder lane
kind = "plan.approved"
lane = "coder"
```

The plan names its ticket with a `Ticket: T-1` header, and the ticket must
be open (`fabricated open T-1`), so it has a worktree. `{file}`, `{test}`
and `{stem}` in `test` come from the spec's `Acceptance: file::test`.

## One attempt

1. **Briefing hook.** `.fabricate/brief.md` in the worktree (kept out of git)
   gets the spec, the plan, the acceptance test, every earlier failure or
   rejection with its output, and the output of each `[hooks] briefing`
   command. A failing briefing hook fails the attempt at `briefing`.
2. **Test first.** The coder runs with `FABRICATE_PHASE=test` and the brief
   on stdin. It may change only test files (the spec lint's test-path rule):
   anything else it touched in this phase fails at `test-first`. The
   acceptance test must then **fail**; if it already passes, that fails at
   `test-first` too. The red proof is needed once per ticket and is kept.
   A later attempt on the same spec version (a retry after `code.failed`,
   `gate.failed`, `code.rejected` or `pm.revise`) whose red proof is already
   kept skips the test phase and goes straight to **Code**; the brief still
   carries the earlier failures and reasons, and the acceptance test must
   still pass after coding. A re-spec clears the red proof, so the test
   phase runs again.
3. **Code.** The coder runs with `FABRICATE_PHASE=code`. A non-zero exit
   fails at `coder`.
4. **End-of-task hooks.** Every `[hooks] end_of_task` command must exit 0
   (`end-of-task`), then the acceptance test must pass (`tdd`).

The coder also gets `FABRICATE_TICKET`, `FABRICATE_ATTEMPT`,
`FABRICATE_BRIEF`, `FABRICATE_ACCEPTANCE` and `FABRICATE_WORKTREE`, and runs
with the worktree as its working directory.

## Autonomy gate

The coder only runs once the repo's last readiness audit is ready
([readiness.md](readiness.md)); until then it answers `code.blocked` with
`stage: "readiness"` and the reason, and touches nothing. Set
`[readiness] require_ready = false` for a repo you manage by hand.

## Events

| Event | When | Payload (plus ticket, plan, spec, worktree, acceptance) |
|---|---|---|
| `code.done` | every check passed | `attempt`, `checks`, `changed` (paths git sees as changed) |
| `code.failed` | a check failed, budget left | `attempt`, `stage`, `reason`, `tail` (last 3 KB of output), `attempts_left` |
| `code.escalated` | the budget is spent | `failures` (each attempt's stage and reason), `reason` |
| `code.blocked` | an escalated ticket comes back with the same spec | `reason` |

`code.rejected` (from a reviewer, with `ticket`, `plan`, `reason`) counts as
a failure and routes back to the coder like `code.failed`. So does
`gate.failed` from the gate stage ([gates.md](gates.md)): it is kept as a
rejection at stage `gate`, and the next brief says it "failed at the gate"
with the gate's reasons, followed by the captured output of each failing
check that printed any (one `## <check>` block each, cut to the same 3 KB
excerpt as a failed attempt's tail), so the retry sees the compiler or test
error itself.

## Revise in place, never discard

A failure or a rejection goes back to the coder lane as an event. The next
attempt runs **in the same worktree**: nothing is reset, and the brief says
what went wrong. Every attempt is kept in `state/code/<ticket>.json`
(`fabricated state` shows it). Failures and rejections share one budget per
spec version; when it is spent the ticket escalates for re-spec, and stays
blocked until the spec changes. A re-spec starts a new budget on the same
worktree and keeps the old attempts. That is RULES.md's "a failed spec check
returns for re-spec, not a retry spiral".

## Not built yet

- **Committing, pushing and the pull request** are the merge hooks, a separate
  stage: [merge.md](merge.md). The coder leaves its work uncommitted in the
  worktree.
- **A bundled coder adapter.** The flows use a fake script; any CLI that reads
  the brief on stdin and edits the working tree fits. A Qwen Code wrapper and
  an ssh wrapper are examples, and one real run is recorded in
  [qwen-coder.md](qwen-coder.md).
- **Reviewing code.** `code.done` routes to a review lane; a reviewer that
  emits `code.rejected` is configuration and a worker, not built in. (The
  merge hooks can also send `code.rejected` back, see merge.md.)
