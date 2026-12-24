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

## Required checks

`[ci] required` is a list of check names, default empty. When it is set and
the fold is `Passed`, the stage reads the checks through `Forge::ci_checks`
and announces `ci.passed` only if every required name is present with
outcome `passed`, matched exactly:

```toml
[ci]
enabled = true
required = ["CI / test", "CI / docs"]
```

A required check that has not reported yet announces `ci.pending` with
`missing` (the missing names); a required check that is present but still
`pending` announces `ci.pending`. Both stay pending until the next
`ci.requested` or `pr.updated` re-reads them. A failing required check
arrives with the `Failed` fold, as `ci.failed`. With `required` empty (the
default) the behaviour is unchanged.

## Events

The stage announces exactly one event, and every one carries the `ticket`,
`number` and `commit` it read:

| Event | When | Payload (plus ticket, number, commit) |
|---|---|---|
| `ci.pending` | the fold is `Pending` or `None` (nothing reported yet), or a `[ci] required` check is missing or still `pending` | `missing`: the missing required check names, when any required check has not reported yet |
| `ci.passed` | the fold is `Passed` and every `[ci] required` name is present with outcome `passed` (or `required` is empty) | — |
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

## Project status

The project status (`project_view::project_status`, the `project_status`
MCP tool and `fabricated project-status`) carries the CI results read-only
in a top-level `ci` object, `{"items": [...]}`: one entry per open ticket
that has a CI result, in the same order as `tickets.items`, each entry the
ticket's latest `ci.*` event in the inbox history — a later `ci.*` event
for the same ticket replaces the earlier result. A ticket without a `ci.*`
event is left out, closed tickets are left out, and with no `ci.*` events
at all the section is `{"items": []}`.

Each entry is the CI result object:

| Field | Value |
|---|---|
| `ticket` | the payload `ticket`: the ticket the entry was found for |
| `status` | the part of the event kind after `ci.`: `pending`, `passed`, `failed` or `timed_out` |
| `event` | the event kind (`ci.pending`, `ci.passed`, `ci.failed` or `ci.timed_out`) |
| `number` | the payload `number`, or null |
| `commit` | the payload `commit`, or null |
| `missing` | the payload `missing` array, or `[]` |
| `failing` | the payload `failing` array, or `[]` |
| `timed_out` | the payload `timed_out` array, or `[]` |
| `refused` | true when the payload has `refused: true`, else false |
| `reason` | the payload `reason`, or null |

The section is read-only: it takes no lock, writes nothing, emits no new
event and adds no config key, and it uses no timers, no polling and no
sleeps (RULES.md §1).

The desktop app's Review & Gates view shows the same result read-only
([gui.md](gui.md)): each review-queue row carries a CI badge and the
selected ticket's detail shows a CI line under the heading, both built by
the `ciModel` helper (`apps/desktop/ui/lib.js`) from this section — `CI
passed`, `CI pending`, `CI failed` or `CI timed out`, with the missing,
failing and timed-out check names and the refusal reason when any, and
*No CI result recorded.* for a ticket without a result.

The Plant Manager shows the same result for the ticket it reviews
([plant-manager.md](plant-manager.md)): the packet carries a top-level
`ci` key, the ticket's latest `ci.*` event in the inbox history as this
same CI result object (`null` when the ticket has none), and the built-in
briefing's `## CI` section renders it (`No CI result recorded.` when it is
`null`, otherwise `CI <status> for PR #<number> at <commit>.` with the
missing, failing and timed-out check names, and the refusal reason when the
forge refused the read). Both read the history read-only and never change
it, so the packet and the status never disagree.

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
