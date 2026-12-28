# Merge hooks and the forge adapter

A lane with `stage = "merge"` ends a coded ticket in a pull request. It runs
in a worker ([workers.md](workers.md)) on `code.done`.

```toml
[merge]
remote = "origin"            # where the ticket's branch is pushed (default origin)
base = "main"                # the pull request's target (default main)
auto_merge = true            # an approved, green pull request merges without waiting for a person (default true; false keeps the manual behaviour)
method = "rebase"            # how the forge merges: rebase (default) or merge
token = "forge_token"        # optional: names a [secrets.*] entry; see below
author_name = "Fabricate Bot"      # optional; default is git's own identity
author_email = "bot@example.com"

[tools]
gh = "gh"                    # the GitHub CLI (default `gh`)

[secrets.forge_token]
env = "FABRICATE_FORGE_TOKEN"      # or: file = "/path/to/token"

[[lanes]]
name = "merge"
slots = 1
stage = "merge"

[[routes]]
kind = "code.done"
lane = "merge"
```

Route `code.rejected` to the coder lane (so it revises in place), and route
`pr.*` (review) and `merge.failed` (operator) wherever your people or
agents are.

## What it does

1. **Hooks again.** The `[hooks] end_of_task` commands run once more in the
   ticket's worktree, with `FABRICATE_PHASE=merge`, then the acceptance
   test. Nothing is committed if either fails.
2. **Commit only the spec's files.** The files the spec lists, plus the
   acceptance test's file, are committed on `fabricate/<ticket>`. A change
   anywhere else is not committed and not dropped: it goes back to the
   coder (`code.rejected`, stage `scope`) so the worktree stays honest.
3. **Push, never forced.** `git push <remote> fabricate/<ticket>`. A branch
   that cannot fast-forward fails; Fabricate does not overwrite it.
4. **Open the pull request** through the forge adapter, or find the one
   already open for the branch.

The merge stage is part of autonomy: while the repo's last readiness audit is
not ready it answers `merge.blocked` and does nothing
([readiness.md](readiness.md)).

## Events

| Event | When | Payload (plus ticket, plan, spec, branch, base, forge) |
|---|---|---|
| `pr.opened` | a new pull request | `commit`, `committed`, `number`, `url` |
| `pr.updated` | the branch already had an open pull request; a revision was pushed | same |
| `code.rejected` | hooks, the test or the scope check failed at merge, or there was nothing to commit | `stage` (`merge-hooks`, `tdd`, `scope`, `commit`), `reason` |
| `merge.failed` | a commit, push or forge problem | `stage` (`commit`, `push`, `pull-request`), `reason`, `refused` |

`code.rejected` has the same shape the coder takes from review, so it routes
back to the coder and counts against its budget: after that, re-spec, as in
[coder.md](coder.md). `merge.failed` is not the coder's fault and is not
counted. The same `code.done` can be sent again once it is fixed: the commit
is recorded before the push, so nothing is committed twice. A revision after
review (`code.rejected` from a reviewer, a new `code.done`) adds a second
commit to the same branch and the same pull request.

Everything is kept in `state/merge/<ticket>.json` (`fabricated state` shows
`merges`): the commits, the pull request, and every outcome including the
failures.

## The forge adapter

(Run against the real `gh` once, on a then-private repository: what matched the fake and what it does not show is in [forge-probe.md](forge-probe.md).)

`Forge` (`crates/fabricate-core/src/forge.rs`) is the interface:

```rust
pub trait Forge {
    fn name(&self) -> &str;
    fn find_open(&self, repo: &RepoRef, head: &str) -> Result<Option<PullRequest>, ForgeError>;
    fn open(&self, req: &PullRequestSpec) -> Result<PullRequest, ForgeError>;
    fn merge_pr(&self, repo: &RepoRef, number: u64, method: MergeMethod) -> Result<(), ForgeError>;
    fn close_issue(&self, repo: &RepoRef, number: u64) -> Result<(), ForgeError>;
}
```

`forge_for(cfg)` picks the adapter from `[repo] forge`. Only `github` exists:
it drives `gh pr list`, `gh pr create`, `gh pr merge` and `gh issue close`
in the checkout.
Any other forge is reported as unsupported until someone implements the
trait and adds it there. Whether v1 ships more than GitHub is still Tom's
call ([PLAN.md §8](PLAN.md)).

`merge_pr` merges an opened pull request with a method: `rebase` (the
default) runs `gh pr merge <number> --repo <owner>/<name> --rebase`,
`merge` runs it with `--merge`. A 401/403 is `ForgeError::Refused`,
reported and not retried with another credential, the token never in any
output — the same as every other call.

`close_issue` closes an issue with `gh issue close <number> --repo
<owner>/<name>`, the token handed to `gh` in its environment only and
scrubbed from any reported error — the same as every other call. Forges
that cannot close issues keep the trait's default, which reports
`ForgeError::Unsupported`.

### The token

- `[merge] token` is a **reference** to a `[secrets.*]` entry (an env var
  or a file). The value is never in `fabricate.toml`.
- It reaches `gh` only as `GH_TOKEN` in the child's environment, never as an
  argument, and anything `gh` printed is scrubbed of it before it is
  reported or kept. Tests check that it is nowhere under the factory.
- Without `token`, `gh` uses its own login.
- **If the token cannot do it, Fabricate says so and stops.** A 401/403 from
  `gh` is `ForgeError::Refused`, reported as `merge.failed` with
  `refused: true` and the forge's message. It does not try another
  credential, another endpoint or another tool. A pull request needs a token
  with pull-request write (and contents write for the push, if the push goes
  through the same credential): fix the token, then send `code.done` again.
- The push uses git's own credentials for `<remote>`; Fabricate sets
  `GIT_TERMINAL_PROMPT=0` so a missing login fails instead of hanging.

## The merge-train stage

A lane with `stage = "merge-train"` keeps a serialised queue of approved
pull requests and advances them one at a time, in queue order. It is reached
by the `pm.approved` route (a recorded Plant Manager approval), by the
`ci.passed`, `ci.failed` and `ci.timed_out` routes (a CI result for a
queued pull request), and by the `land.passed` and `land.failed` routes
(the finished `mode=land` QA run's verdict, from the `qa` stage), and runs
in a worker, like the `ci` stage.

```toml
[[lanes]]
name = "merge-train"
slots = 1
stage = "merge-train"

[[routes]]
kind = "pm.approved"
lane = "merge-train"
[[routes]]
kind = "ci.passed"
lane = "merge-train"
[[routes]]
kind = "ci.failed"
lane = "merge-train"
[[routes]]
kind = "ci.timed_out"
lane = "merge-train"
[[routes]]
kind = "land.passed"
lane = "merge-train"
[[routes]]
kind = "land.failed"
lane = "merge-train"
```

On a `pm.approved` that names the ticket and its pull request (`number`, and
the head `commit` when present), the pull request enters the queue. When it
is not the head of the queue — or `[merge] auto_merge` is `false` — the
stage records the position and announces `merge.train.queued` with `ticket`,
`number` and the 1-based `position`, making no git, forge or merge call. A
pull request already in the queue is not queued twice.

When `[merge] auto_merge` is `true` (the default) and the approved pull
request is the head of the queue, the stage **prepares** it in the ticket's
worktree (`<worktrees root>/<ticket>`, branch `fabricate/<ticket>`):
`git fetch <remote> <base>`, then `git rebase <remote>/<base>` (`[merge]
method` `rebase`, the default) or `git merge <remote>/<base>` (`merge`), then
a `git push --force-with-lease` of the branch. It records the new head SHA
(`git rev-parse HEAD`) on the queue entry and announces `ci.requested` with
`ticket`, `number` and `commit` (the new head SHA), with no merge call yet.

The stage also runs on `ci.passed`, `ci.failed` and `ci.timed_out`. A
`ci.passed` whose `number` is the head's and whose `commit` is the head's
recorded SHA merges the head through `Forge::merge_pr` with `[merge]
method`, removes it from the queue and announces `pr.merged` with `ticket`,
`number` and `commit`. A `ci.failed` or a `ci.timed_out` for the head drops
it, like a `ci.failed` — the `failed.json` reason names the failing or the
timed-out checks (`ci failed: <names>`, `ci timed out: <names>`). A
`ci.passed`, a `ci.failed` or a `ci.timed_out` for another pull request or
another SHA changes nothing and announces `merge.train.queued` for the head
(`merge.train.idle` when the queue is empty). A `ci.pending` is not routed
to the lane and is not acted on.

The stage also runs on `land.passed` and `land.failed`, the finished
`mode=land` QA run's verdict (the `qa` stage writes them to the inbox
directly, once per finished run). They carry `request_id`, `commit` and
`ref` (and `excerpt` on failure), not `ticket`/`number`, so the stage
resolves the pull request the verdict is about by the land `ref` — the PR
head branch `fabricate/<ticket>` — through the forge's `find_open`. With no
`ref` (a patch-only run) or a `ref` naming no open pull request (including
an unresolvable forge) the verdict is **held**, not queued: it is written
atomically to `state/merge-train/land/held/<request_id>.json` with
`request_id`, `ref`, `commit`, `verdict` (`"pass"`/`"fail"`) and `excerpt`
when present. When the `ref` names an open pull request that is not in the
queue (not yet approved) or is queued behind the head, the verdict is
**recorded**, not acted on: it is written atomically to
`state/merge-train/land/<number>.json` with `number`, `request_id`, `ref`,
`commit`, `verdict` and `excerpt` when present (a later verdict for the
same pull request replaces it). In both cases there is no queue change and
no merge call, and the stage announces `merge.train.queued` for the current
head (`ticket`, `number`, `position` 1) or `merge.train.idle` when the
queue is empty; `pm.approved` is never bypassed. A recorded verdict for a
pull request that is not yet approved applies nothing on its own —
`pm.approved` remains required before any merge, and with `[merge]
auto_merge` off the approval prepares no head (it only records the
position) — and a later matching `land.passed` then merges the head
exactly as a matching `ci.passed` does. When the open pull request is the
head, a `land.passed` whose `commit` exactly equals the head's
recorded SHA (both present and equal) merges the head exactly as a matching
`ci.passed` does, and a `land.failed` with a matching SHA drops it exactly
as a matching `ci.failed` does (the `failed.json` reason naming
`land.failed` and the excerpt); otherwise (a different SHA, or the head has
no recorded SHA yet) the verdict is recorded in
`state/merge-train/land/<number>.json` and the head is neither merged nor
dropped, announcing `merge.train.queued` for the head.

Whenever the stage prepares a head and records its new SHA — on
`pm.approved` when the approved pull request is the head, and when it
prepares the next head after one finishes — it then looks for that head's
`state/merge-train/land/<number>.json`: a recorded `verdict` `"pass"` whose
recorded `commit` exactly equals the newly recorded SHA merges the head as
a matching `ci.passed` would and continues with the resulting announcement,
a recorded `verdict` `"fail"` with a matching commit drops it as a matching
`ci.failed` would and continues, and a recorded `commit` that differs (the
update onto the latest base changed the SHA, or the land ran on another
commit) leaves the earlier verdict recorded and the head neither merged nor
dropped, announcing `ci.requested` with the new SHA — there is no automatic
re-run of the land run. An applied (merged or dropped) recorded verdict is
removed from `state/merge-train/land/`.

Right after a head is merged and removed from the queue — before the
`[deploy]` hook runs — the stage closes the head's linked issue when its
ticket is `GH-<n>` with `<n>` a positive integer, through
`Forge::close_issue`; any other ticket makes no forge call. A failed close
(refused, failed, or unsupported) is recorded in
`state/merge-train/close-failed/<number>.json` with `ticket`, `number` (the
pull request's), `issue` (the issue's) and the scrubbed `reason`, and never
undoes the merge or stops the queue: the merge stays, the `[deploy]` hook
still runs, and the train advances and announces exactly as before. A
successful close writes no record. A dropped head (a conflict, `ci.failed`,
a refused or failed merge) never closes an issue. The close adds no event
kind and no config key.

After a head is merged or dropped the stage prepares the new head in the
same run (update onto base, push, record SHA) and announces its
`ci.requested`, so the queue keeps moving without another approval; when
nothing is left it announces the outcome of the head that just finished
(`pr.merged` or `merge.train.failed`).

A rebase or merge conflict (the update is aborted and the worktree left
clean), a `ci.failed` or a `ci.timed_out` for the head, or a refused
(401/403) or otherwise failed merge **drops** the head from the queue and
records it in `state/merge-train/failed.json` with its `reason`, announcing
`merge.train.failed` with `ticket`, `number` and `reason` (`refused: true`
for a refusal) — unless a next head was prepared, in which case that head's
`ci.requested` is announced and the failure is kept in `failed.json`. A
refusal is not retried with another credential and the token is never
logged.

The queue is kept in `state/merge-train/queue.json` under the factory state
root, and the dropped heads in `state/merge-train/failed.json`, both written
by atomic rename in queue order. A land verdict that names an open pull
request but does not act on the head yet is kept in
`state/merge-train/land/<number>.json` (one per pull request, a later
verdict replacing it), and a land verdict that names no open pull request is
held in `state/merge-train/land/held/<request_id>.json`, both written by
atomic rename.

The project status reads the train read-only: `project_status` (and the
`fabricated project-status` and MCP `project_status` it backs) carries a
`merge_train` section computed from `queue.json`, `failed.json` and the
`deploy/` records — the queue in queue order with 1-based positions
(`state` `head` for position 1, `queued` for the rest), the head, the most
recently written deploy record without its `output`, and the dropped heads.
It takes no lock and writes nothing; a missing, unreadable or malformed
directory or file gives the empty/null values, never an error, so the status
stays available ([mcp.md](mcp.md)). The plain-text `fabricated projects
status` table shows the merge-train column (MERGE_TRAIN,
`<queued>/<head or ->/<ok|failed|->`) as well.

The desktop app's Factory Floor shows the same section read-only: the
queue in queue order with the head/queued state and the last deploy line,
built from the record's `ok`, `exit_code`, `timed_out`, `number` and
`ticket` — never its `output` ([gui.md](gui.md)).

The Plant Manager packet reads the train read-only too: its `merge_train`
section carries the ticket's 1-based queue position, the number of queued
entries, and the ticket's latest deploy record without its `output`. It takes
no lock and writes nothing; a missing, unreadable or malformed file gives the
empty/null values and never fails the review, so `pm.review.requested` is
still announced ([plant-manager.md](plant-manager.md)).

### The deploy hook

When `[deploy] command` is non-empty — or `[[deploy.targets]]` is
non-empty — the train runs the post-merge deploy after it merges a head
through `Forge::merge_pr`, removes it from the queue and closes its linked
issue, before the next head is prepared:

```toml
[deploy]
command = ["./scripts/deploy.sh"]   # the hook and its arguments, as argv (default: empty — no hook)
timeout_secs = 600                  # seconds the hook may run before it is killed (default 600; 0 is refused)

[[deploy.targets]]
name = "staging"                     # non-empty, unique within [[deploy.targets]]
adapter = "local"                    # local (default), eas-build or eas-update
command = ["./scripts/deploy.sh"]    # the deploy command and its arguments, as argv
url = "https://staging.example.com"  # the destination URL (default: none)
verify = ["./scripts/verify.sh"]     # commands that must exit 0 after the deploy (default: empty)
auto_promote = false                 # promote to the next target automatically (default false)
rollback = ["./scripts/rollback.sh"] # the rollback hook (default: empty)
```

When `[[deploy.targets]]` is non-empty, the targets run in listed order
instead of the legacy `[deploy] command` hook; with no
`[[deploy.targets]]` the legacy hook behaves exactly as before.

**The legacy hook.** When `[deploy] command` is non-empty and no targets
are configured:

- **Runs in the checkout, as argv.** `command[0]` runs with `command[1..]`
  as its arguments in the `[repo]` checkout — as argv, never through a
  shell, so an argument containing shell syntax such as `;` or `$` is
  passed through literally.
- **Killed after `timeout_secs`.** A separate watchdog process kills the
  hook when it runs longer; the factory itself keeps no timer
  (RULES.md §1).
- **The output is scrubbed.** The hook's stdout and stderr are combined,
  and the resolved value of every `[secrets.*]` entry (the `[merge] token`
  names one of them, so it is included) is replaced by `[redacted]` before
  anything is recorded or emitted; at most the last 3 KB is kept.
- **Recorded and announced.** The run is recorded in
  `state/merge-train/deploy/<number>.json` (`ticket`, `number`, `commit`,
  `ok`, `exit_code` — `null` when the command could not start or timed
  out — `timed_out`, and the scrubbed `output`), and `deploy.done` (exit
  0) or `deploy.failed` (a non-zero exit, a timeout, or a command that
  could not start, with `reason` `exit <code>`, `timed_out` or
  `cannot start: ...` and the scrubbed `output`) is written to the inbox
  directly with `ticket`, `number` and `commit`. The events are unrouted
  in this slice, and the stage's announced result (`pr.merged`, or the
  next head's `ci.requested`) is left unchanged.
- **Never undoes the merge.** A failed or timed-out deploy does not undo
  the merge and does not stop the queue: the train advances as before. A
  dropped head (a conflict, `ci.failed`, a refused or failed merge) never
  runs the hook. With no `[deploy]` section or an empty `command`, nothing
  runs, no record is written and no `deploy.*` event is emitted.

**The targets.** When `[[deploy.targets]]` is non-empty, each target runs
in listed order:

- **The deploy argv.** `local` runs the target's `command`; `eas-build` /
  `eas-update` run the target's `command` when set, otherwise
  `eas build --non-interactive` / `eas update --non-interactive`. The
  argv runs in the `[repo]` checkout — as argv, never through a shell —
  bounded by `[deploy] timeout_secs` (the same watchdog as the legacy
  hook), and its output is scrubbed like the hook's.
- **The verify.** When the deploy exits 0 and the target's `verify` argv
  is non-empty, `verify` runs as one argv in the checkout, with
  `FABRICATE_DEPLOY_URL` set to the target's `url` when the target has
  one, bounded by `[deploy] timeout_secs`.
- **Failure rolls back and stops.** A deploy that fails, times out or
  cannot start, or a verify that fails, records the target as failed,
  writes `deploy.failed` to the inbox directly with `ticket`, `number`,
  `commit`, `target`, `reason` and the scrubbed `output`, runs the
  target's `rollback` argv when non-empty (the rollback hook, as argv in
  the checkout, bounded by `[deploy] timeout_secs`) and records whether
  it exited 0, and stops: no later target runs.
- **Passing promotes, gated by the PM/human.** A target whose deploy and
  verify pass records the target as passed, writes `deploy.done` to the
  inbox directly with `ticket`, `number`, `commit` and `target`, and
  continues to the next target only when the target's `auto_promote` is
  true; when it is false and a later target exists, the run stops there
  and records that promotion is waiting for the PM/human gate.
- **Recorded.** The per-target results (`name`, `ok`, `reason` — empty
  when the target passed — and `rollback_exit`, the rollback hook's exit
  code, `null` when it did not run) are recorded in
  `state/merge-train/deploy/<number>.json` alongside the existing fields
  (`ticket`, `number`, `commit`, `ok`, `exit_code`, `timed_out`,
  `output`): `targets` holds the per-target results in listed order, and
  `promotion_waiting` holds the name of the next target that promotion is
  waiting to run (the target that passed has `auto_promote` false), when
  the run stopped there.
- **Never undoes the merge.** A failed deploy or verify does not undo the
  merge and does not stop the queue: the train advances as before. A
  dropped head never runs the deploy. The stage is event-driven only: no
  timers, no polling, no sleeps (RULES.md §1).

### The checkout sync

Right after a head is merged through `Forge::merge_pr` and removed from the
queue — after the linked-issue close and the `[deploy]` hook, before the
train advances — the stage syncs the `[repo]` checkout to the merged base:
`git fetch <remote> <base>`, then `git merge --ff-only <remote>/<base>` in
the checkout, with `<remote>` the `[merge] remote` (default `origin`) and
`<base>` the `[merge] base` (default `main`).

- **Fast-forward only.** Never a `reset`, a `rebase`, a non-ff merge or
  anything that discards local work.
- **Announced to the inbox directly.** On success `checkout.synced` is
  written to the inbox directly with `ticket`, `number`, `commit` (the
  checkout's new HEAD SHA) and `updated` (`true` when the HEAD moved,
  `false` when the checkout was already at `<remote>/<base>`). The event is
  unrouted in this slice, and the stage's announced result (`pr.merged`, or
  the next head's `ci.requested`) is left unchanged.
- **A failed sync leaves the checkout untouched.** When the checkout cannot
  be fast-forwarded — it has local commits not on `<remote>/<base>` or the
  branches have diverged, local changes would be overwritten, the checkout
  is not on branch `<base>`, `<remote>/<base>` cannot be fetched, or no
  `repo.checkout` is configured — the checkout is left exactly as it was
  and `checkout.sync.failed` is written to the inbox directly with
  `ticket`, `number` and `reason` (short, including git's message, scrubbed
  of every `[secrets.*]` value). A failed sync never undoes the merge and
  never stops the train: the train advances and announces exactly as
  before.
- **A dropped head never syncs the checkout** (a conflict, `ci.failed`,
  `ci.timed_out`, a refused or failed merge), and emits neither
  `checkout.synced` nor `checkout.sync.failed`.
- **No new config key.** The sync reuses `[merge] remote`, `[merge] base`
  and `[repo] checkout`, and is event-driven only: no timers, no polling,
  no sleeps (RULES.md §1).

| Event | When | Payload |
|---|---|---|
| `merge.train.queued` | an approved pull request entered the queue (or was already there), or a `ci.*` result or a `land.*` verdict did not act on the head | `ticket`, `number`, `position` |
| `merge.train.idle` | a `ci.*` result or a `land.*` verdict arrived for an empty queue | `ticket`, `number`, `commit` |
| `ci.requested` | the head was prepared onto the latest base and pushed | `ticket`, `number`, `commit` (the new head SHA) |
| `pr.merged` | the head was merged on a `ci.passed` or a `land.passed` for its recorded SHA | `ticket`, `number`, `commit` |
| `merge.train.failed` | the head was dropped (conflict, `ci.failed`, `ci.timed_out`, a `land.failed`, a refused or failed merge) and no next head was prepared | `ticket`, `number`, `reason`, `refused` (for a refusal) |
| `deploy.done` | the `[deploy]` hook ran after a merge and exited 0, or a `[[deploy.targets]]` target's deploy and verify passed (to the inbox directly, unrouted in this slice) | `ticket`, `number`, `commit`, `target` (for a target) |
| `deploy.failed` | the hook exited non-zero, timed out, or could not start, or a target's deploy or verify failed (to the inbox directly, unrouted in this slice) | `ticket`, `number`, `commit`, `target` (for a target), `reason`, `output` (scrubbed) |
| `checkout.synced` | the checkout was fast-forwarded to `<remote>/<base>` after a merge (to the inbox directly, unrouted in this slice) | `ticket`, `number`, `commit` (the checkout's new HEAD SHA), `updated` |
| `checkout.sync.failed` | the checkout could not be fast-forwarded (to the inbox directly, unrouted in this slice) | `ticket`, `number`, `reason` (scrubbed) |

The stage is event-driven only: no timers, no polling, no sleeps.

## Not built yet

- **CI and review gates** on the pull request (gates).
- Forges other than GitHub, and the GitHub API without `gh`.
- A real reviewer that emits `code.rejected` on the pull request.
