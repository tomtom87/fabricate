# Flow scenario F9: the repo readiness gate

**Test:** [`crates/fabricate-daemon/tests/flow_repo_readiness.rs`](../../crates/fabricate-daemon/tests/flow_repo_readiness.rs).
**Run:** `cargo test -p fabricate-daemon --test flow_repo_readiness`.

The repo readiness exit: both paths demonstrated. Real `fabricated`
processes (the daemon, and `work` processes for the `readiness` and `coder`
lanes), real git, and fixture repos in temp dirs only. Design:
[docs/readiness.md](../readiness.md).

| Case | Shows |
|---|---|
| `f9_a_greenfield_repo_is_scaffolded_audited_and_only_then_may_the_coder_run` | autonomy starts off and the coder answers `code.blocked`; `repo.scaffold` creates and commits a Python repo, which chains by events into the audit → `repo.ready` (origin `scaffold`, TDD probes all caught, benchmarks present); the repo has one commit and nothing stray; `repo.ready` is routed to the operator; autonomy is on and the coder is no longer blocked |
| `f9_an_existing_repo_is_not_ready_until_its_gaps_are_fixed_and_it_is_audited_again` | an existing project with no tests → `repo.not_ready` ("no tests") routed to the operator, autonomy off and the coder blocked with the reason; the repo is untouched (clean, nothing ignored, same commit); a test is added and committed → `repo.audit` → `repo.ready`; both audits are in the history |
| `f9_a_scaffold_refuses_an_existing_repo_and_leaves_it_alone` | `repo.scaffold` into a repo with a commit fails with "not empty"; HEAD and the tree are unchanged; autonomy stays off |
| `f9_a_running_readiness_worker_audits_on_events_alone` | the live daemon and worker: `repo.audit` → dispatched → `repo.ready` → routed to the operator; autonomy on |

Not covered: Node or Go repos in a flow (detection is covered in the core
tests), a real coder behind the gate.
