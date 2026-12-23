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
}
```

`forge_for(cfg)` picks the adapter from `[repo] forge`. Only `github` exists:
it drives `gh pr list`, `gh pr create` and `gh pr merge` in the checkout.
Any other forge is reported as unsupported until someone implements the
trait and adds it there. Whether v1 ships more than GitHub is still Tom's
call ([PLAN.md §8](PLAN.md)).

`merge_pr` merges an opened pull request with a method: `rebase` (the
default) runs `gh pr merge <number> --repo <owner>/<name> --rebase`,
`merge` runs it with `--merge`. A 401/403 is `ForgeError::Refused`,
reported and not retried with another credential, the token never in any
output — the same as every other call.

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
pull requests and merges them one at a time, in queue order. It is reached
by the `pm.approved` route (a recorded Plant Manager approval) and runs in a
worker, like the `ci` stage: it reads no repo of the factory's.

```toml
[[lanes]]
name = "merge-train"
slots = 1
stage = "merge-train"

[[routes]]
kind = "pm.approved"
lane = "merge-train"
```

On a `pm.approved` that names the ticket and its pull request (`number`, and
the head `commit` when present), the pull request enters the queue and the
stage announces `merge.train.queued` with `ticket`, `number` and the 1-based
`position`. A pull request already in the queue is not queued twice. Only
the head of the queue is merged:

- When `[merge] auto_merge` is `true` (the default) the stage merges the head
  through `Forge::merge_pr` with `[merge] method` (`rebase`, the default,
  runs `gh pr merge` with `--rebase`; `merge` with `--merge`), removes it
  from the queue and announces `pr.merged` with `ticket`, `number` and
  `commit`, so the next queued pull request becomes the head and two queued
  pull requests merge serially in queue order.
- When `[merge] auto_merge` is `false` the stage records the position and
  announces `merge.train.queued` but makes no merge call: a person merges.
- A forge refusal (401/403) or any other failed merge announces
  `merge.train.failed` with `ticket`, `number` and `reason`
  (`refused: true` for a refusal), leaves the pull request in the queue
  unmerged, is not retried with another credential, and the token is never
  logged.

The queue is kept in `state/merge-train/queue.json` under the factory state
root, written by atomic rename in queue order.

| Event | When | Payload |
|---|---|---|
| `merge.train.queued` | an approved pull request entered the queue (or was already there) | `ticket`, `number`, `position` |
| `pr.merged` | the head of the queue was merged (`auto_merge` on) | `ticket`, `number`, `commit` |
| `merge.train.failed` | a merge was refused or failed | `ticket`, `number`, `reason`, `refused` (for a refusal) |

The stage is event-driven only: no timers, no polling, no sleeps.

## Not built yet

- **The rest of the merge-train module**: this slice merges the head of the
  queue directly — it does not rebase the pull request onto the latest base,
  wait for a CI result, close the issue, or run a deploy hook after the
  merge. Those are later slices of the merge-train module.
- **CI and review gates** on the pull request (gates).
- Forges other than GitHub, and the GitHub API without `gh`.
- A real reviewer that emits `code.rejected` on the pull request.
