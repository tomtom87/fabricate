# Plant Manager

The Plant Manager is review and check-in by a person, helped by the
subscription CLI they already use (Claude, Grok Build, Codex, Gemini), from
their own session (PLAN §3.6, RULES §2).

**Fabricate never runs those CLIs.** It does not drive them in a loop, start
them in the background, or need an API key for them, so nothing bills a
metered API. Fabricate does the two ends that need no model: it **prepares
the review** and **records the decision**. The middle is the operator's.

```text
pr.opened / pr.updated / gate.held / gate.escalated / plan.escalated / code.escalated / pm.review.request
   │  routed to a lane with stage = "plant-manager"
   ▼
worker: write state/plant-manager/<ticket>/{packet.json, briefing.md, receipt.html, record.json}
   │
   ▼
pm.review.requested ──► (routed, e.g. to an operator lane)

operator: fabricated pm brief T-1   → hands briefing.md to their own CLI, reads its advice, decides
operator: fabricated pm decide T-1 approve|revise|respec [--note "..."] [--by NAME]
   │
   ▼
pm.approved / pm.revise / pm.respec ──► routed by config (pm.revise → the coder)
```

## The packet

`state/plant-manager/<ticket>/packet.json`, schema `fabricate.pm-packet.v1`,
rewritten on each review request:

| Field | From |
|---|---|
| `trigger` | the event that asked: kind, event id, reason, objections |
| `refs` | ticket, plan, spec, branch, worktree, pull request number and URL |
| `spec`, `plan` | the files' text from the checkout |
| `grill` | the plan record: status and every round with its objections |
| `code` | the coder record: status and every attempt (result, stage, reason) |
| `gate` | the gate record: status, failure count, the latest report with every check |
| `diff` | files changed against the base, line counts, `git diff --stat` |
| `tests` | output kept by the coder (failed attempts) and the gate's checks, each capped |
| `merge` | the pull request and commits, once the merge stage has run |
| `merge_train` | the merge train, read-only: the ticket's 1-based queue position (`null` when not queued), the number of queued entries, and the ticket's latest deploy record without its `output` (`null` when it has none) |
| `ci` | the ticket's CI result, read-only: the ticket's latest `ci.*` event in the inbox history (`ci.pending`, `ci.passed`, `ci.failed` or `ci.timed_out`) as the same CI result object the project status `ci` section shows — `ticket`, `status`, `event`, `number`, `commit`, `missing`, `failing`, `timed_out`, `refused`, `reason` — or `null` when the ticket has no such event ([ci-module.md](ci-module.md)) |

A section the factory has nothing for says why (`"missing": "..."`) instead of
failing the review: a plan that escalates before coding has no diff and no gate
yet, and its packet says so. A `plan.escalated` event names no ticket, so the
ticket comes from the plan's `Ticket:` line. The `merge_train` section reads
the merge train's files read-only (no lock, no write); a missing, unreadable
or malformed queue or deploy file gives the empty/null values and never fails
the review, so `pm.review.requested` is still announced. The `ci` key reads
the inbox history (`events/` and `processed/`, in event-id order) the same
way, never changing it; an unreadable history gives `null`, never an error,
so `pm.review.requested` is still announced. Because it is the very object
the project status `ci` section uses, the packet and the status never
disagree.

`record.json` keeps every review (revision, trigger, reason, the packet's
SHA-256) and every decision (revision, decision, note, by, event id), and the
status: `awaiting`, `approved`, `revise` or `respec`.

## The briefing

`briefing.md` is the packet rendered for a person or a CLI: the ground rules
(review only: no edits, pushes or merges; judge against the spec), why the
ticket stopped, and each section, ending with the three `fabricated pm
decide` commands. Hand it over however you use your CLI, for example paste it
into an interactive session or pass it as the first message. `fabricated pm
brief <ticket>` prints it. The briefing is for this machine: it names local
paths (the packet, the worktree). To paste it into a hosted CLI, a chat or an
issue, use `fabricated pm brief <ticket> --shareable`: the factory's own roots
become `<state>`, `<worktrees>` and `<checkout>`, the worktree line is dropped,
and any other absolute path (the home directory, build directories in test
output) becomes `<path>`. It is a convenience, not a guarantee: read what you
share. Windows paths are not recognised.

The `## CI` section shows the packet's `ci` key: `No CI result recorded.`
when it is `null`, otherwise one line `CI <status> for PR #<number> at
<commit>.`, followed, when non-empty, by `Missing required checks:
<names>.`, `Failing checks: <names>.` and `Timed-out checks: <names>.` —
check names joined with `, ` — and, when the read was refused, by `The forge
refused the read: <reason>.`

Bring your own with `[plant_manager] template = "path/to/briefing.md"`.
`fabricated pm template` prints the built-in one to start from. Placeholders:
`{{ticket}}`, `{{trigger}}`, `{{reason}}`, `{{revision}}`, `{{packet}}`,
`{{worktree}}`, `{{refs}}`, `{{spec}}`, `{{plan}}`, `{{grill}}`, `{{code}}`,
`{{gate}}`, `{{diff}}`, `{{tests}}`, `{{merge_train}}`, `{{ci}}`,
`{{decide}}`.
Unknown placeholders are left as they are. A template that does not use
`{{ci}}` renders as before, without a `## CI` section. A template that
cannot be read fails the review (the job finishes failed with the reason)
rather than writing an empty briefing.

## The receipt

`receipt.html` is written beside `packet.json` and `briefing.md` in
`state/plant-manager/<ticket>/`, and rewritten on every review revision. It is
a deterministic, self-contained HTML assurance receipt: a record that a review
was requested, bound to the commit under review and to the packet.

It is **bound to the commit** the review is about: the ticket worktree's
`HEAD` (`git rev-parse HEAD` in the worktree), falling back to the packet's
`refs.commit` when the ticket has no open worktree, and to a `missing: ...`
line when neither is available — reading the commit never fails the review. It
is **bound to the packet** by its SHA-256, computed exactly as `record.json`
records it (`sha256_hex(packet.to_string().as_bytes())`), so the receipt and
the record name the same packet.

Every figure is read from the packet, never re-collected: the ticket, the
review revision, the trigger kind, the reason and objections, the branch, the
pull request number, the commit and the packet SHA-256, and one row per
section — spec, plan, grill (status and rounds), code (status, `red_proven`,
attempts), gate (status, failures, the latest checks with their name and
status), diff (files changed), tests (each entry's source, name and ok),
merge, merge train and CI (status and commit). A section the packet marks
`missing` shows its `missing` reason. The receipt ends with a derived verdict
line, `gate passed`, `gate failed` or `no gate result`, taken from the
packet's gate status.

It is **self-contained** (inline CSS only, no scripts, no external links or
assets) and **safe**: every value copied from the packet or the repository is
HTML-escaped, and no local absolute path, the worktree path or the state root
appears in it. It is **deterministic**: no clock, timestamp, timer, polling or
random ids — the same packet and commit give byte-identical HTML. It emits no
event and changes no ticket, plan, gate, decision or packet content.

The receipt is **tamper-evident by its hashes, not signed**: the commit and
the packet SHA-256 let a reader check that the receipt matches the commit
under review and the packet `record.json` recorded, but nothing signs who
wrote it.

## The decision

`fabricated pm decide <ticket> approve|revise|respec [--note N] [--by NAME]`
records the decision on the latest review and emits:

| Decision | Event | Typical route |
|---|---|---|
| `approve` | `pm.approved` | an operator lane: the pull request is ready for a person to merge (Fabricate does not merge to main) |
| `revise` | `pm.revise` | the coder: taken like a review rejection, with the note as the reason, revised in place, and back through the gate and the merge to a new review |
| `respec` | `pm.respec` | whoever owns the spec |

The payload carries the ticket, plan, spec, branch, pull request, the review
revision, the decision, the note (also as `reason`) and who decided.
`--by` defaults to `operator`.

One decision per review: a second one is refused until a new review request
reopens the ticket. Deciding with no review requested is refused. `pm decide`
takes no writer lock: it adds one inbox file and updates this ticket's record
under a per-ticket file lock (the stage takes the same lock), so it is safe next
to a running daemon.

A decision whose kind has no route in the config is still rejected to
`state/inbox/rejected/` with its reason, and no job is queued for it —
routing is unchanged — but the ticket view counts it as one of the ticket's
events, in emit order, so the ticket's `status`, `stage`, `last_event` and
the detail's `events` follow the decision.

## Posting the decision to GitHub (opt-in)

Off by default. With `[plant_manager] post_decisions = true`, `fabricated pm
decide` also posts one comment with the decision on the forge, through the same
`Forge` adapter and `gh` the merge stage uses (`gh issue comment <number>
--repo owner/name --body ...`, which takes a pull request number too). The
comment goes to the ticket's pull request, or, when it has none, to its issue
(a ticket named `GH-<n>`); with neither, nothing is posted. It reads:

```text
**Plant Manager decision: approve** on T-13 (review revision 1, by tom)

does what the spec says
```

The decision is recorded and announced first. A comment that cannot be posted
(no `[repo]`, a refused token, `gh` failing) is reported on stderr as
`fabricated: the decision was recorded but the GitHub comment failed: ...` and
the command still succeeds; it is not retried. The JSON `pm decide` prints has
`"posted": <number>` when a comment went out and `null` otherwise. With the
option off no forge call is made at all. This is a plain comment, not a pull
request review (no approve or request-changes state on GitHub).

## Config

```toml
[plant_manager]
# template = "briefing.md"     # optional, relative to fabricate.toml
# post_decisions = false       # true: comment each decision on the pull request or issue

[[lanes]]
name = "plant-manager"
slots = 1
stage = "plant-manager"

[[routes]]
kind = "pr.*"
lane = "plant-manager"
[[routes]]
kind = "gate.escalated"
lane = "plant-manager"
[[routes]]
kind = "pm.review.requested"
lane = "operator"
[[routes]]
kind = "pm.revise"
lane = "coder"
[[routes]]
kind = "pm.approved"
lane = "operator"
[[routes]]
kind = "pm.respec"
lane = "operator"
```

## Not yet

- Opening the operator's CLI with the briefing in a terminal tab for them.
  That is the GUI's job, and it must stay a session the operator drives.
- Posting the decision as a real pull request *review* (approve or request
  changes on GitHub). The opt-in comment above is built and tested only with a
  fake `gh`; it has never posted to real GitHub.

Tests: `crates/fabricate-core/tests/plant_manager.rs`, the coder's
`a_plant_manager_revise_goes_back_to_the_coder_with_the_note`, and the flow
scenario [F13](flow/F13-plant-manager.md).
