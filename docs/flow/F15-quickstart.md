# Flow scenario F15: the no-GUI quickstart

**Test:** [`crates/fabricate-daemon/tests/flow_quickstart.rs`](../../crates/fabricate-daemon/tests/flow_quickstart.rs).
**Run:** `cargo test -p fabricate-daemon --test flow_quickstart`, or on its own
`scripts/quickstart.sh` (after `cargo build --release -p fabricate-daemon`).

The page [docs/quickstart.md](../quickstart.md) is a script that is run. Real
`fabricated` processes, real git and worktrees, a local bare remote, and the
scripted coder, reviewer and `gh` in
[`examples/quickstart/`](../../examples/quickstart/).

| Case | Shows |
|---|---|
| `f15_the_quickstart_runs_from_setup_to_a_decision` | `scripts/quickstart-setup.sh` makes the demo factory; `probe`; `open` and `drain` make the worktree; `lint`; `spec.saved` → `spec.linted`; `plan.saved` → `plan.approved` → `code.done` → `gate.passed` → `pr.opened` → `pm.review.requested`; the packet and briefing exist, the fake `gh` was asked to create a PR; `pm decide approve`; the branch has the commit; `close`; `watchdog` is `ok`. Each step's output is checked |
| `f15_the_quickstart_runs_with_the_daemon_and_workers_live` | the same, with `fabricated run` and a `work` process per lane started first and reacting to events: the review is awaiting, then approved |
| `f15_every_command_in_the_page_is_a_line_in_the_script` | each `fabricated ...` command in a code block of the page is a line of `scripts/quickstart.sh`, and the files it names exist |

The first fresh-clone run found two real bugs, both fixed with a test: a
relative `--config` (and the default `./fabricate.toml`) gave relative state
and worktree paths, which the worktree step refused; and `[tools]` paths were
not resolved against the config's directory.

Not covered: a real coder, reviewer or forge (the point of the page is that
they are stand-ins), and platforms other than Unix.
