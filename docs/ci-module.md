# The CI watcher

A lane with `stage = "ci"` reads a pull request head's CI status from the
forge and announces one `ci.*` event. It is a **stage**, like the gate or the
merge, run by a worker ([workers.md](workers.md)), event driven and without
timers (RULES.md §1). It reads the forge, not the ticket's worktree, and
changes nothing: no commit, no edit, no state of its own.

```text
pr.opened      ─▶ ci ─▶ ci.pending    ─▶ (re-read on the next event)
pr.updated     ├▶ ci.passed     ─▶ operator / merge
ci.requested   ├▶ ci.timed_out  ─▶ operator (the timed-out checks)
               └▶ ci.failed     ─▶ operator (failing checks, or a refused read)
```

Which events go where is up to the routes. A typical setup watches the pull
request the merge stage opens:

```toml
[ci]
enabled = true

[repo]
forge = "github"
owner = "acme"
name = "widget"

[tools]
gh = "gh"

[[lanes]]
name = "ci"
slots = 1
stage = "ci"

[[routes]]
kind = "pr.opened"
lane = "ci"
[[routes]]
kind = "pr.updated"
lane = "ci"
[[routes]]
kind = "ci.requested"
lane = "ci"
```

## What it reads

The job's payload must carry `ticket`, `number` and `commit`. The merge stage
puts all three on `pr.opened` and `pr.updated` ([merge.md](merge.md)); an
operator — or a forge webhook delivery that forwards a check-run update —
emits `ci.requested` with them to re-read on demand.

The stage reads the CI status of `commit` in the configured `[repo]` through
`Forge::ci_status` (`crates/fabricate-core/src/forge.rs`), which folds the
commit statuses and the check runs of that SHA into one result:

| Fold | When |
|---|---|
| `None` | no check runs and no commit statuses |
| `Pending` | a check run is queued or in progress, or a commit status is pending |
| `Failed` | a commit status is `error`/`failure`, or a check run concluded `failure`, `cancelled`, `timed_out`, `action_required` or `startup_failure` |
| `Passed` | there are checks and none is pending or failing |

When the fold is `Failed`, the stage also reads the checks through
`Forge::ci_checks` (`crates/fabricate-core/src/forge.rs`) to tell a
timed-out check run from the other failing checks. It reports one entry
per commit status and per check run of the SHA — `name`, `url` and an
outcome of `pending`, `passed`, `failed` or `timed_out` — reusing the same
two `gh api` reads and the same parsing as `ci_status`: a check run that
concluded `timed_out` is `timed_out`, and a commit status is never
`timed_out`. A 401/403 is `ForgeError::Refused`, reported and not retried,
as for `ci_status`.

## Events

The stage announces exactly one event, and every one carries the `ticket`,
`number` and `commit` it read:

| Event | When | Payload (plus ticket, number, commit) |
|---|---|---|
| `ci.pending` | the fold is `Pending` or `None` (nothing reported yet) | — |
| `ci.passed` | the fold is `Passed` | — |
| `ci.timed_out` | the fold is `Failed` and at least one check run concluded `timed_out` | `timed_out`: the timed-out checks, each with `name` and `url`; `failing`: the other failing checks, may be empty |
| `ci.failed` | the fold is `Failed` with no timed-out check run | `failing`: the failing checks, each with `name` and `url` |
| `ci.failed` | the forge refused the read (401/403) | `refused: true`, `reason` |

When the fold is `Failed` and at least one check run concluded `timed_out`,
the stage announces `ci.timed_out` with `timed_out` (the timed-out checks,
each with `name` and `url`) and `failing` (the other failing checks, which
may be empty); only a `Failed` fold with no timed-out check run arrives as
`ci.failed`.

When the forge refuses the read — a 401/403, a missing or expired token, a
lacking permission — the stage announces `ci.failed` with `refused: true` and
the forge's message. It is reported, not retried with another credential,
another endpoint or another tool, as for the merge ([merge.md](merge.md)):
fix the token, then send the event again.

## Off by default

`[ci] enabled` is off by default. A disabled stage makes no forge call,
announces nothing and changes no state: the job finishes failed with a reason
that names `[ci] enabled`. Unknown keys under `[ci]` are rejected by the
loader.

## No polling

The stage re-reads only when an event arrives: a `pr.updated` after a
revision is pushed, a `ci.requested` from an operator or a forge webhook
delivery, or the next `pr.opened`. There is no timer and no poll loop
(RULES.md §1); a check that is `ci.pending` stays pending until the next
event re-reads it.
