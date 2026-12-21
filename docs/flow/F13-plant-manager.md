# Flow scenario F13: the Plant Manager

**Test:** [`crates/fabricate-daemon/tests/flow_plant_manager.rs`](../../crates/fabricate-daemon/tests/flow_plant_manager.rs).
**Run:** `cargo test -p fabricate-daemon --test flow_plant_manager`.

The Plant Manager without the GUI. Real `fabricated` processes (the
dispatcher, and `work` processes for the `coder`, `gate`, `merge` and
`plant-manager` lanes), real git and worktrees, a local bare remote, a fake
coder and a fake `gh`. No review CLI is run, by design. Design:
[docs/plant-manager.md](../plant-manager.md).

| Case | Shows |
|---|---|
| `f13_a_pull_request_gets_a_packet_and_the_operator_approves` | `plan.approved` → `code.done` → `gate.passed` → `pr.opened` → `pm.review.requested` (revision 1, PR 13) routed to the operator; the packet has the spec, plan, gate results and diff; `pm brief` prints the briefing with the decide commands; `pm decide approve --note --by` → `pm.approved` routed to the operator, recorded; a second decision is refused |
| `f13_revise_goes_back_to_the_coder_and_comes_back_for_review` | `pm decide revise --note` → `pm.revise` → the coder (attempt 2, stage `plant-manager`, the note as reason) → gate → merge → `pm.review.requested` revision 2, whose packet shows the trip back; then approve |
| `f13_an_escalation_asks_for_review_and_respec_goes_to_the_operator` | a failing gate with `max_failures = 1` → `gate.escalated` → `pm.review.requested`; the packet and briefing carry the failing output; `pm decide respec` → `pm.respec` routed to the operator |
| `f13_decide_needs_a_review_and_a_known_decision` | deciding before any review is refused ("no review"), an unknown decision is refused, `pm brief` fails before a review, `pm template` prints the built-in template |
| `f13_a_running_plant_manager_worker_works_on_events_alone` | the live daemon and four workers: `plan.approved` → … → `pm.review.requested` routed; `pm decide approve` next to the running daemon is routed too |
| `f21_decisions_are_not_posted_by_default` | with no `post_decisions`, `pm decide` makes no `gh` comment call and prints `"posted": null` (spec s12) |
| `f21_an_enabled_plant_manager_posts_its_decision_as_a_comment` | `[plant_manager] post_decisions = true`: `pm decide approve` runs `gh issue comment 13 --repo o/n --body ...` (fake `gh`) with the decision, ticket, who and the note, and prints `"posted": 13` |
| `f21_a_failing_comment_does_not_undo_the_decision` | a `gh` that fails on `issue comment`: stderr says the decision was recorded but the comment failed, the command succeeds, the record says approved |

Not covered in a flow (covered in the core tests): `code.escalated` and
`plan.escalated` packets (the ticket from the plan's `Ticket:` line), a packet
with missing sections, a custom or unreadable template, replays and bad
ticket ids.
