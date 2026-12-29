# The planner

```toml
[planner]
command = ["my-planner"]   # any program: prompt on stdin, a spec (markdown) on stdout
max_attempts = 2

[[lanes]]
name = "planner"
slots = 1
stage = "planner"

[[routes]]
kind = "issue.fetched"
lane = "planner"
```

`fabricated issue <number> [--ticket T]` fetches an issue of the configured
`[repo]`, emits `issue.fetched`, and also opens the ticket
(`ticket.opened`, so the next drain makes its worktree; `--no-open` skips that)
and reports `"opened": true|false`. The planner stage turns it into a linted
spec, revising in place with the lint findings. See [specs.md](specs.md) for
the format and [flow/F16-planner.md](flow/F16-planner.md) for what is shown.
The planner never has to be a model: the example in `examples/qwen-coder/` can
be pointed at one the same way.

A webhook delivery can start this too. A lane with `stage = "issue-source"`,
routed from `forge.issue.opened` (see [webhook.md](webhook.md)), does what
`fabricated issue <n>` does: the issue file, `ticket.opened` for `GH-<n>`, and
`issue.fetched` for the planner lane. It skips a delivery for another
repository (`issue.skipped`, `other-repo`) and an issue already fetched
(`already-fetched`, meaning its `issue.fetched` is in the inbox; a file left
by a crash without it is completed by the next job instead). This is shown in
[flow/F20-issue-webhook.md](flow/F20-issue-webhook.md) with signed POSTs from
the test and a fake `gh`, not a real GitHub delivery.

## The plan writer

```toml
[plan_writer]
command = ["my-plan-writer"]   # prompt on stdin (the spec and the plan format), a plan on stdout
max_attempts = 2
author = "plan-writer"         # must differ from [grill] reviewer_name

[[lanes]]
name = "plan-writer"
slots = 1
stage = "plan-writer"

[[routes]]
kind = "spec.linted"
lane = "plan-writer"
[[routes]]
kind = "plan.revise"
lane = "plan-writer"
[[routes]]
kind = "plan.saved"
lane = "grill"
```

A `spec.linted` event (which carries the ticket through from `issue.fetched`)
becomes `plans/<name>.md`. The plan is checked: its header names the spec, the
ticket and an author who is not the reviewer, it has numbered steps, and it
passes the grill's static checks against the real checkout. On findings the
command runs again with its previous output and the findings; when attempts run
out nothing is written and `plan.write.escalated` is announced. An existing plan
file is never overwritten. [flow/F17-plan-writer.md](flow/F17-plan-writer.md).

A `plan.revise` (a failed grill round, with the reviewer's objections in the
event) is handled by the same stage: the plan writer revises the plan **in
place**, keeping its `## Grill history`, and re-saves it as `plan.saved` for
another round. The revision keeps the plan's `Author:` and `Ticket:` (when it
has them) and is checked the same way; on findings it retries, and when
attempts run out it is `plan.write.escalated` and the plan is left as the grill
left it. This is what keeps an unattended run moving: a defective plan is
revised by the plan writer instead of stalling on the operator lane
([flow/F6-spec-plan-grill.md](flow/F6-spec-plan-grill.md)).
