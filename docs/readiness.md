# The repo readiness gate

Onboarding a repo is a gate, not a checklist. **Autonomy stays off until the
gate is green** (RULES.md §11): while the last audit of the repo is missing or
not ready, the `code` and `merge` stages answer `code.blocked` and
`merge.blocked` and change nothing. Planning stages (spec lint, grill) are not
autonomy and are not gated. A lane with `stage = "readiness"` runs the gate in
a worker ([workers.md](workers.md)).

```toml
[readiness]
require_ready = true          # default; false switches the gate off
require_lint = true           # default; a missing or failing lint blocks
# Commands, each a program and arguments. Optional: detection fills them in.
# language = "rust"
# build = ["cargo", "build", "--all-targets", "-q"]
# test  = ["cargo", "test", "-q"]
# lint  = ["cargo", "clippy", "-q", "--all-targets", "--", "-D", "warnings"]
# smoke = [["./target/debug/app", "--help"]]
max_probes = 3                # source files the TDD audit breaks
min_caught_percent = 50       # share of them the tests must notice

[[lanes]]
name = "readiness"
slots = 1
stage = "readiness"

[[routes]]
kind = "repo.audit"          # also repo.scaffold and repo.scaffolded
lane = "readiness"
# and route repo.ready / repo.not_ready to your operator lane
```

Commands come from the factory config, then the repo's own
`.fabricate/readiness.toml` (the same `build`, `test`, `lint`, `smoke` keys),
then detection.

## Existing repos: `repo.audit`

The audit works in a **throwaway copy of the repo's HEAD** (`git archive`),
under `state/readiness/work/`, removed afterwards. The checkout is only read:
nothing is built, written or left in it, and uncommitted changes are noted but
not audited (the audit is of HEAD). It then:

1. **Detects** the language and build tool from markers: `Cargo.toml` (cargo),
   `go.mod`, `package.json` (npm, pnpm or yarn by lockfile, using its
   `build`/`test`/`lint` scripts; npm's placeholder test script does not
   count), `pyproject.toml`/`setup.py`/`requirements.txt` (pytest if
   configured, otherwise unittest; ruff or flake8 if configured), and a
   `Makefile` with `build`/`test`/`lint` targets. The primary language is the
   first marker found; the others are listed as `also`.
2. **Finds the existing tests** (files by the spec lint's test-path
   convention, test functions by their usual markers, including Rust's inline
   `#[test]`) and the lint.
3. **Builds, tests, lints and smoke-tests**, timing each. Those timings are
   the **benchmarks** in the report (`build_ms`, `test_ms`, `lint_ms`). No
   limit is applied to them: there is no measured data for one yet.
4. **TDD audit.** Are there tests; do they run green on the unbroken code; do
   they fail when code breaks? Up to `max_probes` of the largest source files
   (not setup scripts, `scripts/`, `docs/`, `examples/`) are emptied one at a
   time and the tests run again. A test run that stays green means that file
   is not exercised. At least `min_caught_percent` of the probes must be
   caught. **That 50% is a Fabricate default, not a measured limit.**

**What the probe does and does not prove.** Emptying a file is a blunt
mutation. In a compiled language it breaks the build, so a catch there means
the file is part of what the tests run, not that an assertion covers its
behaviour. It does catch the real gaps: code no test touches, and a test
suite that cannot fail. Finer mutation testing is not built.

**Not ready** is reported, with reasons, for: no commits or not a repo; no
test command; no tests; a failing build; failing tests on the unbroken code;
a missing or failing lint (when required); a failing smoke command; and tests
that do not catch enough broken code. Gaps that do not block (uncommitted
changes, files the tests do not exercise but under the threshold, no build
step) are `notes`.

**The gate has no timeouts.** A build or test that never returns holds that
worker, not the factory; flagging it is the outside watchdog's job
(RULES.md §1), which is not built. Dependencies are not installed in the
copy: for a project that needs an install step, make it part of `build`
(for example `["sh", "-c", "npm ci && npm run build"]`).

## Greenfield: `repo.scaffold`

`{"language": "python"|"rust", "name": "demo"}` lays out a clean repo at
`[repo] checkout`: the language's layout with one real passing test, a
`scripts/check.sh` (the fast local lint and tests), a pre-commit hook in
`.githooks/` (turned on after the first commit), a CI **stub** in `docs/ci/`
(not in `.github/workflows/`, so it does nothing until you move it),
Fabricate's `docs/RULES.md`, `docs/LESSONS.md`, `specs/` and `plans/`, a
`.fabricate/readiness.toml`, and a `fabricate.toml.example`. It commits once
and announces `repo.scaffolded`, which routes back into the same audit: a
scaffold must pass its own gate, and the tests prove it does.

**It only scaffolds into an empty (or absent) directory.** Anything else is
refused and left exactly as it was, so it can never overwrite a real repo.
Bad names and unknown languages are refused before anything is created, and a
failure part-way removes what it wrote.

## Events and state

| Event | When | Payload |
|---|---|---|
| `repo.ready` | the audit found no reason to block | the report |
| `repo.not_ready` | at least one reason | the report, `reasons` first |
| `repo.scaffolded` | a new repo was laid out and committed | `path`, `language`, `name`, `files`, `commit` |
| `code.blocked` / `merge.blocked` | the coder or merge stage ran while autonomy is off | `stage: "readiness"`, `reason` |

The report (`state/readiness/<owner>-<name>.json`, shown by `fabricated
state` under `readiness`, with `autonomy`) holds the language and tool,
commands, tests found, every step with its time and the tail of any failure,
the benchmarks, the TDD probes, the verdict, `reasons` and `notes`, and a
`history` of every audit's verdict, so a fixed repo keeps the record of what
was wrong. The gate follows the **last** audit: fix the repo, commit, and send
`repo.audit` again.

```sh
fabricated --config fabricate.toml emit repo.audit
fabricated --config fabricate.toml work readiness      # a worker for the lane
fabricated --config fabricate.toml state               # readiness, autonomy
```

## The stopwatch

The benchmarks need a clock, and RULES.md §1 bans timers. A stopwatch is not
a timer: nothing waits on it and nothing is started, retried or killed
because of it. `crates/fabricate-core/src/bench.rs` is the one place that
reads one, and `tests/no_timers.rs` allows `Instant::now` in that file only
(every other timer pattern stays banned there too).

## Not built yet

- Languages beyond python and rust for scaffolding; a Node or Go scaffold.
- Mutation testing finer than emptying a file.
- Machine-level benchmarks (CPU, RAM, disk, GPU) belong to the hardware wizard.
- A readiness check on a pull request's branch, and re-audit on a schedule
  or on merge (an event that says the repo changed would trigger it).
- Installing dependencies for the audit; the operator puts that in `build`.
