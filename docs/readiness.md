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

## Repo onboarding scan (L18a)

`readiness::scan_onboarding` scans a repo deterministically and
`qa::propose_onboarding` turns the scan into the onboarding proposal.
Both read the repo and write nothing; the live dry-run probe and the
Day-0 baseline are L18b, and the `fabricated onboard` CLI and the
Onboarding PR (never mutating main) are L18c.

- **Project directories and stacks.** The scan walks the repo with the
  same ignored-directory rules as the audit (`.git`, `target`,
  `node_modules`, `vendor`, ...) and records every directory that
  directly holds a stack marker, the root included (`.`), sorted by
  path: `cargo` (`Cargo.toml`), `node` (`package.json`), `php`
  (`composer.json`, `phpunit.xml`, `phpunit.xml.dist`, `symfony.lock`),
  `python` (`pyproject.toml`, `setup.py`, `setup.cfg`,
  `requirements.txt`, `Pipfile`), `go` (`go.mod`), `expo` (`eas.json`,
  recorded in addition to `node`) and `make` (`Makefile`, `makefile`,
  `GNUmakefile`).
- **Existing CI and compose files.** `Jenkinsfile`, `.gitlab-ci.yml`,
  `.circleci/config.yml`, `azure-pipelines.yml`, `bitbucket-pipelines.yml`,
  `.travis.yml` and the files directly under `.github/workflows/` are
  recorded as existing CI; `docker-compose.{yml,yaml}` and
  `compose.{yml,yaml}` as compose files. They are only recorded: nothing
  is created, and no hosted CI workflow is ever written.
- **Path-scoped proposed checks.** Each project directory's checks
  carry a new optional `path` on `[[qa.checks]]` (relative to the repo
  root, validated relative and without `..`, naming the check on
  failure), and the names are prefixed by the path when it is not the
  root (`services/api:test`), so they stay unique. The qa runner honours
  it: a pathed check runs with its working directory at
  `<scratch worktree>/<path>`, and a path missing from the worktree
  fails the check with an excerpt naming the missing path. The checks
  per stack are the ones CI auto-detect proposes (`fmt`/`clippy`/`test`
  for cargo, `test`/`lint` for go, node and python), `phpunit` with a
  junit result file for php, `make-test`/`make-lint` for make (only when
  no other stack in the directory proposed a test check) and
  `expo-doctor` for expo. A Cargo workspace root's `cargo test` covers
  its member directories, so their cargo checks are not proposed.
  Existing `[[qa.checks]]` are never overwritten.
- **Profile recommendation.** `qa-only` when no test check is proposed
  or existing CI was found (keep their CI and drop in QA beside it);
  `gradual` when there is more than one project directory, or a `php`
  or `make` stack; `full-factory` otherwise.
- **The proposal.** `qa::propose_onboarding` returns the scan, the
  proposed checks, the recommended profile, the proposed
  `fabricate.toml` text (`[qa]` with `enabled = true` and the profile's
  mode, one `[[qa.checks]]` per check — it parses with the config
  loader) and the Onboarding Report markdown (the stacks by project
  directory, the existing CI and compose files, the proposed checks —
  every one `not probed` until the L18b dry-run probe — and the
  recommended profile with its one-line reason).

## Repo onboarding probe (L18b)

`qa::probe_onboarding` is the live dry-run probe. It takes the L18a
onboarding proposal for the git repo, checks the repo's HEAD out into a
detached scratch worktree (`<worktrees root>/onboard-probe`, a stale
worktree of that name removed first), and runs every proposed check
there — each with its `path` honoured (a `path` other than `.` runs in
`<scratch>/<path>`; a path missing from the worktree is a `failed`
check with an excerpt naming the missing path) — running all of them
rather than stopping at the first failure. Each check runs under the
deploy hook's watchdog process, so the factory keeps no timer
(RULES.md §1).

Each check is marked:

- **`verified`** — it exited 0.
- **`unverified`** — it failed and is env/secret-bound: the command
  could not start because the program was not found, or its scrubbed
  output (lower-cased) carries any of the markers `environment
  variable`, `env var`, `not set`, `missing env`, `missing secret`,
  `secret`, `credential`, `unauthorized`, `authentication`, `api key`,
  `api_key`, `token`, `econnrefused`, `connection refused`, `could not
  resolve host`, `network is unreachable`, `command not found`, `no
  such file or directory`, `cannot find module`, `modulenotfounderror`,
  `is not recognized`. The matched reason is stored on the check.
- **`failed`** — any other failure (a non-zero exit, or killed after
  the timeout).

The **Day-0 baseline** is written atomically to
`<state_root>/onboarding/baseline.json`: the probed commit, the
recommended profile, and one entry per check with name, path, command,
status, exit_code and the scrubbed excerpt. The Onboarding Report is
rendered with each check's probe status in place of `not probed`, and
after the proposed-checks table a `Day-0 baseline: <path>` line naming
the baseline file (the L18a proposal report keeps `not probed` and
carries no such line). The scratch worktree is removed afterwards
(`git worktree remove --force` + `git worktree prune`, also on
failure), so the repo's working tree, branch and HEAD are left
unchanged. A git-level failure (an unresolvable HEAD, a `worktree add`
failure, or a directory that is not a git repository) is an error
naming the reason, and writes no baseline.

The probe is a library function; the `fabricated onboard` CLI and the
Onboarding PR (never mutating main) are L18c.

## `fabricated onboard` (L18c)

`fabricated onboard [<path>] [--pr] [--branch <name>]` runs the L18b
probe on the git repo at `<path>` (the `[repo] checkout` when set, else
the current directory) and writes the Onboarding Report to
`<state_root>/onboarding/report.md` and the proposed config to
`<state_root>/onboarding/fabricate.toml` (the probe also writes
`baseline.json` there), then prints a JSON summary: the probed
`commit`, the recommended `profile`, one `{"name", "status"}` entry per
probed check, the absolute paths `baseline`, `report` and
`proposed_config`, and `pr` (null without `--pr`). A probe failure
(for example a path that is not a git repository) exits non-zero and
writes nothing.

With `--pr` (and `--branch <name>`, default `fabricate/onboarding`) it
opens the Onboarding PR: the report and the proposed config are
committed on the new branch in a scratch worktree
(`<worktrees root>/onboard-pr`, removed afterwards) as `ONBOARDING.md`
plus `fabricate.toml` — or `fabricate.onboarding.toml` when the commit
already has a `fabricate.toml`, which is never overwritten — only that
branch is pushed, and the pull request is opened against the base
branch through the forge (an already open one from the branch is
reused). The repo's working tree, current branch, HEAD and the base
branch are never changed.

## Not built yet

- Languages beyond python and rust for scaffolding; a Node or Go scaffold.
- Mutation testing finer than emptying a file.
- Machine-level benchmarks (CPU, RAM, disk, GPU) belong to the hardware wizard.
- A readiness check on a pull request's branch, and re-audit on a schedule
  or on merge (an event that says the repo changed would trigger it).
- Installing dependencies for the audit; the operator puts that in `build`.
