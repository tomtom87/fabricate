# Gates

A gate decides whether a change goes on. It is a **stage**, like the grill or
the coder, run by a worker ([workers.md](workers.md)), event driven and
without timers (RULES.md §1). It reads the ticket's worktree and changes
nothing: no commit, no edit.

```text
code.done ─▶ gate ─▶ gate.passed    ─▶ merge (pull request)
 pr.opened        ├▶ gate.failed    ─▶ coder (revises in place, reasons in its brief)
 pr.updated       ├▶ gate.escalated ─▶ operator (back for re-spec)
 gate.requested   ├▶ gate.held      ─▶ operator ─▶ fabricated resolve ─▶ gate.resolve ─▶ gate
                  └▶ gate.blocked   (escalated; waits for a spec change)
```

Which events go where is up to the routes. A typical setup puts the gate
between the coder and the merge:

```toml
[[lanes]]
name = "gate"
slots = 1
stage = "gate"

[[routes]]
kind = "code.done"       # and/or pr.opened, pr.updated, gate.requested
lane = "gate"
[[routes]]
kind = "gate.resolve"
lane = "gate"
[[routes]]
kind = "gate.passed"
lane = "merge"
[[routes]]
kind = "gate.failed"
lane = "coder"
[[routes]]
kind = "gate.held"       # and gate.escalated, gate.blocked
lane = "operator"
```

A job needs `plan` in its payload (the ticket and spec come from the payload
or the plan's `Ticket:` and `Spec:` lines) and an open ticket worktree. Every
payload the gate announces carries the `ticket`, `plan`, `spec`, `branch` and
`source` on, so `gate.passed` can go straight to the merge stage, and
`gate.failed` straight back to the coder.

## Checks

The checks run in order, all of them (the report is complete even when an
early one fails), in the ticket's worktree. "Changed" means every file that
differs from the merge base with `[gates] base` (default `[merge] base`):
committed on the ticket's branch or still in the worktree, untracked files
included, `.fabricate/` excluded.

```toml
[gates]
max_failures = 2             # default; then gate.escalated (anti-spiral)
# base = "main"              # default: [merge] base

[[gates.checks]]
name = "lint"
kind = "command"
command = ["cargo", "clippy", "-q", "--", "-D", "warnings"]

[[gates.checks]]
name = "tests"
kind = "command"
command = ["cargo", "test", "-q"]

[[gates.checks]]
kind = "acceptance"

[[gates.checks]]
kind = "spec-conformance"

[[gates.checks]]
kind = "blast-radius"
# max_files = 7              # default, RULES.md §5 (measured)
# max_code_files = 2         # default, RULES.md §5 (measured)
deny = [".github/", "docs/ci/"]

[[gates.checks]]
kind = "coverage"
command = ["cargo", "llvm-cov", "--lcov", "--output-path", "lcov.info"]
report = "lcov.info"
# min_percent = 50           # default, not measured

[[gates.checks]]
kind = "system1"             # see system1.md
```

With no checks listed, the gate runs `acceptance`, `spec-conformance` and
`blast-radius`.

| Kind | Passes when | Fails when |
|---|---|---|
| `command` | the command exits 0 (an excerpt of the output kept) | it does not, or no command is configured |
| `acceptance` | the spec's `Acceptance: file::test` passes, run through `[coder] test` | it fails, the spec names none, or `[coder] test` is missing |
| `spec-conformance` | every changed file is in the spec's `Files:`, and the acceptance test file and `(new)` files exist | a change is outside the spec, or something the spec needs is missing |
| `blast-radius` | files and non-test code files are within the limits, and no denied path is touched | any limit is passed; the report gives files, code and test files, lines added and removed |
| `coverage` | each changed code file is at least `min_percent` covered in the LCOV report | **fail-closed**: no command, the command fails, no report, a changed code file missing from the report or with no line data, or under the minimum |
| `system1` | the System 1 adapter says pass | it says fail; it says hold → the check holds; an engine error holds (or fails with `on_error = "fail"`), never passes |

Each check reports `pass`, `fail` or `hold`, a reason, how long it took, and a
detail object. The gate is `gate.failed` if any check failed, else
`gate.held` if any held, else `gate.passed`.

A check that runs a command (a `command` check, the acceptance test, the
coverage command) runs in a defined environment: the gate worker's own
environment is cleared first, and the check sees only `PATH`, `HOME`,
`CARGO_HOME`, the worker's `FABRICATE_*` variables and its own
`FABRICATE_PHASE=gate`. A variable the operator set for their own tooling
(so the dogfood shell's `SETTLE_RAW=1`) cannot change how the repo's checks
behave: the same change gets the same verdict whether or not the worker's
environment carries it.

A check that runs a command (a `command` check, the acceptance test, the
coverage command) keeps at most 3 KB of the output in its `tail`. Output
that fits is kept whole. Longer output keeps the lines from the first line
that looks like a failure (`FAILED`, `failures:`, `assertion`, `panicked`,
`error:`, `error[`, `Diff in`, `Mismatch`, or a line starting with `error`),
or from the start if there is none, then a `... (N bytes omitted) ...`
marker, then the end, so an early assertion or fmt diff is not lost behind
later output. If that first failure line is already within the last 3 KB,
the plain tail is kept. When the first failure line is a test panic
(`thread '...' panicked at ...`) or the `failures:` header, the excerpt
also keeps a short window around the first later line that looks like the
script's own error (a line containing `expected`, of the form `<tool>: ...`,
or containing `error` or `FAILED`), placed between the panic and the end
with `... (N bytes omitted) ...` markers, still at most 3 KB, so a stored
failure says why the script failed, not only that a test panicked.

The coverage command writes its report into the worktree; the gate removes
the report again if it was not there before, so the next run's "changed"
list is not polluted.

## Anti-spiral re-verification

Each ticket has a failure count, per spec (RULES.md §2, §5). A pass resets it.
When a ticket fails the gate for the `max_failures`th time on the same spec,
the gate announces `gate.escalated` instead of `gate.failed`: the change goes
back for a re-spec, not round the coder again. Until the spec changes, any
further gate job for that ticket answers `gate.blocked` and runs nothing.
Changing the spec (its text, read from the checkout) starts the count again.

`gate.failed` sent to the coder counts as a rejected attempt there too, with
stage `gate`, so the coder's own budget (`[coder] max_attempts`) also applies.

## Holding and resolving

A held change waits; nothing is merged. A person resolves it with an event:

```sh
fabricated --config fabricate.toml resolve T-12 pass --reason "reviewed the CI change" --by tom
fabricated --config fabricate.toml resolve T-12 fail --reason "split this"
```

`resolve` emits `gate.resolve` (no lock; safe next to a running daemon). The
gate stage releases it (`gate.passed`, with `resolved_by`) or fails it
(`gate.failed`, counted towards escalation). Resolving a change that is not
held is refused, and the worker finishes the job failed with that reason. The
desktop app's Review & Gates tab resolves held changes the same way
(Pass / Fail), by emitting this event; see [gui.md](gui.md).

## State

`state/gates/<ticket>.json`: status (`pending`, `passed`, `failed`, `held`,
`escalated`), the failure count and spec hash, the refs of the last gated
change, and the last 20 reports (each with every check). `fabricated state`
lists them under `gates`.

## Not built

- Coverage formats other than LCOV, and per-line coverage of only the changed
  lines (the gate works per changed file).
- Blast radius beyond the files themselves (callers, dependants).
- A watchdog for a check that hangs (as for every stage, outside the core).
