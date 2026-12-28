# Workers

The dispatcher routes events and hands out lane slots. It never does the
work itself. A lane with a built-in `stage` (`spec-lint`, `grill`, `code`, `merge`, `readiness`, `wizard`, `gate`, `recipe`, `plant-manager`, `qa`)
has its work done by **workers**: separate `fabricated work <lane>`
processes. A slow reviewer or coder holds only its own lane.

```
job.claimed ─► dispatcher writes state/work/<lane>/pending/<event_id>.json   (Dispatched)
                      │
worker (notify on pending/) ─ rename ─► active/<event_id>.json   (only one worker wins)
                      │  runs the stage in the checkout or the ticket's worktree
                      ├─► emits the result event (spec.linted, plan.approved, code.done, ...)
                      ├─► emits job.finished (ok, or failed if the stage could not run)
                      └─► done/<event_id>.json  (the report)
```

- **Driven by events, with no timers.** A worker arms a filesystem watch on
  its lane's `pending/` and only then drains it, so an order that lands in
  between is not missed. `--drain` does what is waiting and exits; the flow
  tests use it.
- **No writer lock.** A worker only adds inbox files and moves its own order
  files. The daemon stays the single writer of lane state; `job.finished`
  from the worker is what frees the slot.
- **Exclusive claims.** Claiming is a rename, so two workers on one lane never
  take the same order. A replayed `job.claimed` is not queued twice.
- **Shared records take turns.** Two grills of one plan, or two coders on
  one ticket, serialise on an OS file lock (`state/plans/.<name>.lock`,
  `state/code/.<ticket>.lock`). The lock is dropped if a worker dies.
- **A crashed worker leaves its order `active`.** If a worker dies between
  claiming an order and finishing it, the order stays in `active/`, its job
  stays running in its lane slot, and nothing in the core retries it: the core
  has no timers and does not poll. `fabricated state` shows `pending`,
  `active` and `done` per staged lane. Each active order has a claim record
  (`active/<event_id>.claim`: the worker's pid and process start time), and
  the **outside watchdog** (`fabricated watchdog`, run by an external health
  check) uses it to report a dead worker or an order running too long, and
  with `--requeue` to put a dead worker's order back. A running worker also
  registers under `workers/`, so the watchdog can report orders waiting in a
  lane nobody serves
  ([docs/watchdog.md](watchdog.md), [F14](flow/F14-watchdog.md)). By hand, a
  person can still move the file back to `pending/` or emit `job.finished`
  for it (`fabricated finish`).

```sh
fabricated --config fabricate.toml run            # the dispatcher
fabricated --config fabricate.toml work grill     # one worker per staged lane, as many as you like
fabricated --config fabricate.toml work coder
```

## The `qa` stage

The `qa` stage runs the QA scheduler. On a `land.requested` or a
`qa.requested` claimed on a lane with `stage = "qa"`, it reads the record
named by the event's `request_id` from
`<state_root>/state/qa/<request_id>.json`, re-runs the scheduler over
every queued record, runs the local CI of every started `ci` run (below),
and announces the result. It reads the state root, and — when the
`[repo] checkout` is a git repository — the repo checkout.

**Priority classes.** Each queued record is classified into one of three
classes, scheduled in this order:

1. **Land** (merge-blocking) — a `Land` mode record. It gates a land, so
   it is scheduled first, oldest `request_id` first, on the lowest free
   slot — a non-reserved slot when one is free, otherwise a reserved
   slot.
2. **Agent check** — a `Check` mode record with a job outside the
   background list. It is scheduled next, oldest first, on a free
   non-reserved slot, only while no land record is still waiting.
3. **Background** — a `Check` mode record whose jobs are all in the
   background list. It is scheduled last, oldest first, on a free
   non-reserved slot, only while no land and no agent-check record is
   still waiting.

The background list is `[qa] background` when non-empty, else
`impact, testgen, fuzz, deps, eval, browser, grinder`. A request whose
jobs include `ci` is never background.

**Background stays out of the lane queue.** `qa::submit` classifies a
request against the default background list (it has no config) and writes
the queued record of a background-class request without emitting an inbox
event, so it never enters the lane queue; the scheduler starts it when a
non-reserved slot is free.

**Slot budget and the reserved land slot.** The records are scheduled
over the `[qa] slots` budget: a fixed `slots = N`, or `slots = "auto"`,
which takes the machine tier's `coder_slots` from
`<state_root>/state/machine.json` when the wizard recorded a tier, else
the qa lane's `slots` (from `<state_root>/state/lanes/<lane>.json` when
the lane file is recorded, else the configured lane), else 1. The budget
is capped by the qa lane's slots and never below 1. `[qa]
reserve_land_slots` (default 1) slots are held for land: the highest slot
indices (`budget - reserved .. budget`); the rest are non-reserved
(`0 .. budget - reserved`). Agent checks and background runs take
non-reserved slots only.

**Dedup.** A queued record whose key — `(ref, patch, jobs sorted)` —
equals that of a running record, or of an earlier queued record (lowest
`request_id`), gets `shared_with` set to that record's `request_id` and
is never started separately: the duplicates share one run and one slot.

**The records are the schedule.** There is no separate schedule file: a
started record is written with `state = "running"` and its `slot`, and a
running record occupies that slot. The scheduler runs under the
`state/qa` edit lock, so the records are always consistent. A freed slot
is picked up on the next qa-stage claim: every `land.requested` /
`qa.requested` claim re-runs the scheduler over all records on disk,
which starts any queued record (including a held background record) whose
slot is now free. No timers, no polling (docs/RULES.md §1, §5).

**CI auto-detect.** `qa::propose_checks(root, cfg)` proposes
`[[qa.checks]]` from readiness detection and never overwrites the
operator's config: when `cfg.qa.checks` is non-empty it returns those
checks unchanged (same names, commands, order); otherwise, per detected
language, Rust gets `fmt` (`cargo fmt --all --check`, only with a
`rustfmt.toml` or `.rustfmt.toml`) and `clippy` (the clippy argv
`readiness::defaults` uses, only with a `clippy.toml`, `.clippy.toml` or
`[lints` in `Cargo.toml`), then `test` with the detected test command;
Go, Node and Python get `test` with the detected test command, plus
`lint` when a lint command was detected; anything else (including a
Makefile-only repo) gets none. The legacy PHP proposal
(`readiness::is_php`: the repo root holds `composer.json`, `phpunit.xml`
or `phpunit.xml.dist`) then adds `phpunit`
(`vendor/bin/phpunit --log-junit qa-junit.xml`) with
`results = "qa-junit.xml"` and `format = "junit"` when no `phpunit`
check is proposed yet, and the custom-stack Makefile proposals
(`readiness::make_target`) add `make-test` (`make test`) when the repo
has a `test` Makefile target and no `test`/`phpunit` check is proposed
yet, and `make-lint` (`make lint`) when it has a `lint` target and no
`lint`/`make-lint` check is proposed yet — the same names and argv as
the L18 onboarding proposal. A repo root holding `eas.json` plus an
Expo app config (`app.json` or any `app.config.*`) is Expo/EAS:
`propose_checks` appends `expo-doctor` (`npx expo-doctor`, `path` /
`results` / `format` unset) after the existing Node proposals.
`qa::propose_targets(root, cfg)` proposes `[[qa.targets]]` the same
way: when `cfg.qa.targets` is non-empty it returns those targets
unchanged (same order); otherwise, an Expo/EAS repo root gets one
`eas-mobile` target (`platform = "ios,android"`, `adapter = Eas`, no
distro, no remote, no tags) and anything else gets none. Each proposed
check carries only `name` and `command` (`path`, `results` and `format`
unset), and both functions are pure: they read the repo, write nothing,
and use no timers.

**Drop-in config (L13a).** `qa::init_config(root)` builds the minimal
drop-in `fabricate.toml` for the repo at `root`: the `[factory]`
placeholders, a `[qa]` section with `enabled = true` and
`mode = "qa-only"`, and one `[[qa.checks]]` per `qa::propose_checks`
proposal, rendered by the onboarding TOML renderer with the `qa-only`
profile. It is pure: it reads the repo and writes nothing. The returned
text loads with `Config::load_resolved` as a `qa-only` config whose
checks are exactly the proposed ones.

**The `qa init` CLI (L13b).** `fabricated qa init [<path>]` writes
`qa::init_config(root)` to `<root>/fabricate.toml` (`root` is `<path>`
when given, else the current directory): the zero-factory drop-in, it
works with no existing `fabricate.toml` and no `--config`. It refuses to
overwrite an existing `<root>/fabricate.toml` (a non-zero exit that names
the file on stderr and leaves it unchanged) and a `<path>` that is not an
existing directory (a non-zero exit that writes nothing). On success it
writes the file atomically, prints one JSON line
`{"config": "<path written>", "mode": "qa-only"}`, and exits 0.

**Local CI runner.** When the `[repo] checkout` is a git repository, the
qa stage runs every started `ci` run to completion (`qa::run_started`);
with no checkout, or a checkout that is not a git repository, it is a
no-op and the stage only schedules. Each run resolves the record's `ref`
in the checkout (`git rev-parse --verify "<ref>^{commit}"`; a patch-only
record uses `HEAD`) and checks it out into a detached scratch worktree at
`<worktrees root>/qa-<request_id>`, applies the record's patch with
`git apply` when present, and runs the checks in order — the
`[[qa.checks]]` list (else the auto-detected checks for the scratch
worktree), then the `command`-kind checks from `[[gates.checks]]` when
that section is configured (the built-in default gate checks need a
ticket spec and are not run; other gate kinds are skipped) — each as argv
in the scratch worktree with stdin closed and stdout+stderr captured,
under the deploy hook's watchdog process, killed after `[deploy]
timeout_secs` (default 600). The run stops at the first failing check (a
non-zero exit or a command that cannot start fails; exit 0 passes; a
check killed by a signal fails with an excerpt saying it was killed after
the timeout); with no checks at all the run fails with an excerpt saying
no checks are configured or detected. After the checks and the teardown,
before the result is stored, the run processes the `[[qa.targets]]`
entries with `adapter = "jenkins"` that the record selected (the
request's `targets` empty or naming the target): when the target's
`remote` is a relative path with no `..` component naming an existing
file in the scratch worktree, the run triggers it as `sh <remote>` in
the scratch worktree under the slot environment (a trigger that cannot
start, or a non-zero exit, fails the target); otherwise the target is
import-only (no trigger). The run then reads the target's results file,
in order `<name>.xml` (JUnit), `<name>.tap` (TAP), `qa-junit.xml`
(JUnit), `qa.tap` (TAP), parsing the first existing file with the
existing parsers. The target's `checks` entry is named after the target:
`status = "pass"` when the trigger ran with exit 0 (or there was no
trigger) and no failures were parsed, else `status = "fail"`; each
parsed failure becomes one `failures` packet (`kind = "test"`, the
parsed file/line, `repro_cmd` from the trigger's argv, tagged against
the Day-0 baseline like the check packets). A failed target fails the
run; a missing results file with a successful or absent trigger passes
with no packets. No polling, no timers. The result is stored atomically on
the record — `state` `passed`/`failed`, `verdict` `pass`/`fail`, the
full `commit` SHA, one `checks` entry per check that ran (`name`,
`status`, `exit_code`, the scrubbed `excerpt`), the failing check's
`excerpt` (absent on pass), and the `slot` cleared — and on every record
whose `shared_with` is the run's `request_id`, so duplicates share one
result. `qa.finished` is written to the inbox directly, once per finished
run (shared records get none), with `request_id`, `verdict`, `commit`,
`mode`, and `excerpt` on failure. A finished run whose record is
`mode=land` writes one more event to the inbox directly, once per finished
run (shared records get none): `land.passed` for a pass verdict,
`land.failed` for a fail verdict, each with `request_id`, `commit` and
`ref` (and `excerpt` on failure) — the merge-train handoff (see
[merge.md](merge.md), the merge-train stage); a `mode=check` run writes
neither. The scratch worktree is removed (also
on failure) with `git worktree remove --force` and `git worktree prune`,
never touching the checkout's own working tree or current branch; a
run-level git failure (an unresolvable `ref`, a `worktree add` failure,
or a `git apply` failure) is a `failed` run with an excerpt naming the
reason, so the runner always makes progress. The freed slot starts the
next waiting record in the same drain: the runner re-runs the scheduler
over all records after its runs, so with one slot the second queued run
starts and finishes in the same qa-stage claim. The stage's announcement
is chosen from the record and slot captured before the runner ran, so
`land.queued`, `qa.started` and `qa.deferred` keep their payload rules.

**[qa.env] slot environment (L13a).** Every command a run spawns — the
`[qa.env] setup` entries, the `[qa.env] teardown` entries, the checks
and the jobs — runs under the run's slot environment:
`FABRICATE_SLOT_PORT = 20000 + <the record's 0-based slot>` (0 when the
record has no slot) and `FABRICATE_WORKTREE = <the absolute scratch
worktree>`. `setup` and `teardown` are lists of one-argv entries (like
`[qa] deps_cmd`); an empty list means none. The `setup` entries run in
order in the scratch worktree before the checks and jobs, stopping at
the first failure: a failing entry skips the checks and jobs, fails the
run with an excerpt `qa.env setup failed: <entry>` (the failed entry's
argv, space-joined), and the run stores no checks. The `teardown`
entries run in order in the scratch worktree before the scratch
worktree is removed — all of them, even after one fails: a failing
entry fails an otherwise passing run with an excerpt `qa.env teardown
failed: <entry>` and keeps the earlier excerpt of a run that already
failed. A run-level git failure (an unresolvable `ref`, a `worktree
add` failure, or a `git apply` failure) runs neither the `setup` nor
the `teardown` entries. With both lists empty the run behaves as
before, plus the two environment variables.

**Impact job (L9).** When a started record's `jobs` include `impact`,
the runner also computes the blast radius of the files the record
changes (`code_graph::impact` over the module graph of the checked-out
commit) and stores it on the record as `impact` with `blast_radius`
(the changed modules plus their direct dependants) and `untested`
(the direct dependants with no tests). The changed files are the
patch's touched files when the record carries a patch (the `git apply`
diff plus the untracked files the patch added), else the branch's
files against the merge-base of the checked-out SHA and `[merge] base`
(resolved in the checkout, falling back to `origin/<base>`), with the
files changed against the first parent when no merge-base exists or the
SHA is the base itself. An impact-only record (no `ci` job) runs no
checks and ends `passed` with verdict `pass`; impact never changes the
verdict of a run that also runs `ci`, and records whose jobs include
neither job are unchanged.

**Deps job (L10).** When a started record's `jobs` include `deps`,
the runner runs `[qa] deps_cmd` in the scratch worktree, reusing the
check runner (the deploy hook's watchdog process, stdin closed,
output scrubbed of every secret), and stores each line of the
scrubbed output whose trimmed text contains `advisory`
(case-insensitive) or an advisory id of the form `RUSTSEC-YYYY-NNNN`
on the record as a `deps` finding `{"status": "finding",
"message": <the trimmed line>}`, in output order, duplicates kept
once (an output with no such lines stores an empty list). The
command's exit code does not matter. An empty `deps_cmd` stores
`deps: [{"status": "skipped", "reason": "no deps_cmd configured"}]`
and a tool that cannot start stores
`deps: [{"status": "skipped", "reason": "missing tool:
<program>"}]` (the program is `deps_cmd[0]`); neither fails the
run. A deps-only record (no `ci` job) runs no checks and ends
`passed` with verdict `pass`; deps never changes the verdict of a
run that also runs `ci`, and records whose jobs do not include
`deps` are unchanged.

**Fuzz job (L11).** When a started record's `jobs` include `fuzz`,
the runner runs `[qa] fuzz_cmd` in the scratch worktree, reusing the
check runner (the deploy hook's watchdog process, stdin closed,
output scrubbed of every secret), with every `{fuzz_runs}`
placeholder replaced by `[qa] fuzz_runs` (default 2000; run-count
bounded, never a timer; when no argument contains the placeholder,
the decimal run count is appended as one extra final argument). On a
crash (a non-zero exit or a kill) the crash input (the contents of
the file `crash-input` in the scratch worktree root when that file
exists, otherwise the scrubbed combined stdout+stderr of the
fuzzer) and a `repro-test.md` repro test (a markdown artifact naming
the request id, the commit SHA, the argv that ran space-joined, the
crash input path, and the scrubbed fuzzer output tail) are saved
under `<state_root>/state/qa/<request_id>/`, and the repro test path
is recorded in the record's `repro_tests`; the record carries
`fuzz: {"status": "crash", "runs": <fuzz_runs>, "crash_input":
<crash input path>}`. A passing fuzzer (exit 0) stores
`fuzz: {"status": "pass", "runs": <fuzz_runs>}`; an empty
`fuzz_cmd` stores `fuzz: {"status": "skipped", "reason": "no
fuzz_cmd configured"}`, a tool that cannot start stores
`fuzz: {"status": "skipped", "reason": "missing tool:
<program>"}` (the program is `fuzz_cmd[0]`), and an I/O error
writing an artifact stores `fuzz: {"status": "skipped", "reason":
"cannot write artifact: <error>"}` (no `repro_tests`); none of
these fails the run. A fuzz crash fails a record without a `ci` job
(an excerpt `fuzz crash: <crash input path>`) and never changes the
verdict of a record with `ci`, where the checks decide and the fuzz
result is only stored; records whose jobs do not include `fuzz` are
unchanged.

**Testgen job (L12a).** When a started record's `jobs` include
`testgen`, the runner runs `[qa] testgen` in the scratch worktree,
reusing the check runner (the deploy hook's watchdog process, stdin
closed, output scrubbed of every secret), with the record's changed
files (the impact job's changed-file rule) appended as extra
arguments. On exit 0 the command's scrubbed stdout is saved as the
proposed tests at
`<state_root>/state/qa/<request_id>/proposed-tests.md` and the record
carries `testgen: {"status": "proposed", "artifact": <that path>,
"changed_files": [...]}`; the proposals are artifacts only, never
written into the checkout or committed. An empty `testgen` stores
`testgen: {"status": "skipped", "reason": "no testgen configured"}`,
a tool that cannot start stores `testgen: {"status": "skipped",
"reason": "missing tool: <program>"}` (the program is `testgen[0]`),
a command that did not run stores `skipped` with the runner's reason,
a non-zero exit or a kill stores `skipped` with reason `testgen
failed` (no `proposed-tests.md` is written), and an I/O error writing
the artifact stores `testgen: {"status": "skipped", "reason": "cannot
write artifact: <error>"}`; none of these fails the run. A testgen-only record (no `ci` job) runs no checks and ends
`passed` with verdict `pass`; testgen never changes the verdict of a
run that also runs `ci`, where the checks decide and the testgen
result is only stored; records whose jobs do not include `testgen`
are unchanged.

**Eval job (L12b).** When a started record's `jobs` include `eval`,
the runner loads the sealed calibration set at `[qa] eval_set` (a
string, relative to the scratch worktree; default
`recipes/sbak-assurance/calibration.json`, the same default as
`fabricated calibrate`) with `calibration::check_set`, runs the
configured `[grill] reviewer` once, blind, in the scratch worktree
with `calibration::blind_prompt` on its stdin via
`calibration::run_reviewer` (which feeds stdin, unlike the check
runner), keeps the verdict lines with
`calibration::verdict_lines`, and scores them with
`calibration::score`. On success the record carries
`eval: {"status": "scored", "set": <eval_set path>, "seeds": N,
"caught": N, "missed": [...], "clean": N, "false_alarms": [...],
"fnr": F}`; a set file that does not exist stores
`eval: {"status": "skipped", "reason": "no eval set: <eval_set
path>"}`, an empty `[grill] reviewer` stores `skipped` with reason
`no [grill] reviewer configured`, and a set that fails
`calibration::check_set`, a reviewer that cannot start or exits
non-zero, or verdicts `calibration::score` rejects store `skipped`
with the error text as the reason; every skip does not fail the
run. An eval-only record (no `ci` job) runs no checks and ends
`passed` with verdict `pass`; eval never changes the verdict of a
run that also runs `ci`, where the checks decide and the eval
result is only stored; records whose jobs do not include `eval`
carry no `eval` field.

**Browser job (L12c).** When a started record's `jobs` include
`browser`, the runner runs every configured `[[qa.browser]]` suite
(`name`, `command`, `browsers`, `viewports`, `visual_diff_baseline`)
once, headless, in the scratch worktree, with the suite's settings in
its environment (`FABRICATE_QA_BROWSER_SUITE`, `FABRICATE_QA_BROWSERS`
(the comma-joined `browsers`), `FABRICATE_QA_VIEWPORTS` (the
comma-joined `viewports`), `FABRICATE_QA_VISUAL_DIFF_BASELINE` (the
`visual_diff_baseline`, the empty string when absent), and
`FABRICATE_QA_ARTIFACT_DIR`), the artifact directory
`<state_root>/state/qa/<request_id>/browser/<suite name>/` created
first so the suite stores its screenshots and traces there, through
the watchdog process with `[deploy] timeout_secs` and the output
scrubbed of every secret. After the suite exits, the runner reads
`visual-diffs.json` in that directory (a JSON array of
`{ "viewport", "browser", "diff_pct", "artifact_url" }`) and lists the
other files in it (sorted, full paths) as the suite's `artifacts`. The
record carries `browser: {"status": "ran" | "failed" | "skipped",
"suites": [{"name", "status": "passed" | "failed" | "skipped",
"exit_code", "visual_diffs": [...], "artifacts": [...], "reason"}],
"visual_diffs": [...], "reason"}` — the job's `visual_diffs` is the
suites' diffs concatenated in suite order. No `[[qa.browser]]` entry
records `browser: {"status": "skipped", "reason": "no
[[qa.browser]] configured"}` (with `suites` and `visual_diffs`
absent); a suite whose command cannot start records that suite
`skipped` with `exit_code` null and reason `missing tool:
<command[0]>`; a suite that exits non-zero or is killed records that
suite `failed`; a `visual-diffs.json` that is not valid records that
suite `failed` with reason `invalid visual-diffs.json: <error>`; a
missing `visual-diffs.json` means no visual diffs. The job's `status`
is `failed` when any suite failed, `skipped` when every suite was
skipped (with the job's `reason` the first skipped suite's `missing
tool: <command[0]>`), else `ran`. A failed browser job fails a record
without a `ci` job (state `failed`, verdict `fail`, an excerpt
`browser suite failed: <name>` naming the first failed suite) and never
changes the verdict of a record with `ci`, where the checks decide and
the browser result is only stored; skipped suites never fail the run; a
record without a `ci` job and without a failed browser suite ends
`passed` with verdict `pass`; records whose jobs do not include
`browser` carry no `browser` field.

**Baseline & flake tracker (L14).** When a started `ci` run's checks
fail, the runner parses the failing check's full scrubbed output
(before the 3 KB tail cut) into structured failure packets stored on
the record's `failures` array (and on every record that shares the run):
one packet per failed test parsed from the output in the cargo/libtest
form (a line `test <name> ... FAILED`, with `file` and `line` from the
matching `thread '<name>' panicked at <file>:<line>:<col>:` line, or the
older `thread '<name>' panicked at '<message>', <file>:<line>:<col>`
form, and `file` and `line` null when no location is found), else — when
the check configures a `results` file with `format = "junit"` or
`"tap"` and that file exists in the check's working directory after the
failure — the failed tests parsed from it (JUnit: one packet per
`<testcase>` element carrying a `<failure` or `<error` child, with the
element's `name`, `file` and `line` attributes; TAP: one packet per
`not ok <n> <description>` line not marked `# SKIP` or `# TODO`
(case-insensitive), the test the description or `test <n>` when there is
none, with `file` and `line` taken from the indented YAML diagnostic
block between `---` and `...` that follows it (the `file:` / `line:`
keys, including when nested under `at:`, surrounding quotes stripped;
null when there is no such block or key), else exactly one packet for
the check itself. Each
packet carries `file`, `line` and `test` (null on a `check` packet),
`kind` (`"test"` for a parsed failed test, `"check"` for the failing
check itself), `repro_cmd` (the failing check's configured argv, plus
the test name as one extra final argument when `test` is not null and
the argv's first element is not `cargo`, since cargo test selection
needs `--`), `new_vs_main` and `flaky`. `new_vs_main` is false when the
main baseline already carries the failure — the baseline at
`<state_root>/state/qa/baseline.json` when that file exists, else the
Day-0 snapshot at `<state_root>/onboarding/baseline.json` (a missing,
unreadable or malformed file means no baseline) — has a check with the
same name whose `status` is `"failed"` and the packet's `test` is null
or that baseline check's `excerpt` contains the test string; otherwise
it is true. A suspicious failure (at least one packet `new_vs_main`) is
rerun right away, in the same scratch worktree with the same `path` and
slot environment, up to `[qa] flake_retries` times (default 1), stopping
at the first rerun that passes: a passing rerun replaces the check's
stored entry with the rerun's passing result, tags the packets
`flaky = true`, and the run continues with the next check as if the
check had passed (the flaky packets stay in `failures`); every rerun
failing (or no rerun, when the failure is not suspicious or
`flake_retries` is 0) tags the packets `flaky = false` and the check
fails the run as before. The run stops at the first non-flaky failing
check, whose packets (together with the packets of any earlier flaky
checks) make up `failures`; a finished `ci` run with no failures stores
`failures` as `[]`, and records without a `ci` job, and runs that fail
before any check runs (an unresolvable ref, a failed `git worktree add`,
a failed `git apply`, or a failed `[qa.env] setup`), store no
`failures`.

**Reporters & feeds (L16a).** When a QA run finishes, `qa::finish_run`
dispatches each `[[qa.reporters]]` entry once per finished run, after the
`qa.finished` (and, for a `mode=land` run, `land.passed` or
`land.failed`) events are written to the inbox. Shared records report
nothing: only the record that owns the run fires its reporters. A
reporter fires only when its `on` list is empty or contains an event the
run emitted — always `qa.finished`, plus `land.passed` or `land.failed`
for a `mode=land` run. A reporter failure is logged (scrubbed of
secrets) to stderr and never changes the verdict or fails the run.

- **`github_pr`** keeps exactly one comment per pull request, found by
  the marker `<!-- fabricate-qa-report -->` and updated in place (a
  `PATCH` of the existing comment rather than a second create). The
  comment carries the marker, the verdict, the request id, the commit
  SHA, the mode, the ref, and — on a fail — the scrubbed excerpt. It
  also sets the commit status of the checked commit: `success` on a
  pass, `failure` on a fail, with context `fabricate/qa` and a
  description of the verdict (plus the scrubbed excerpt trimmed to 140
  chars on a fail). The reporter needs a `[repo]` configured with
  `forge = "github"` and a request with a non-blank `ref` (the head the
  open pull request is found on).

- **`email`** sends a scrubbed plain-text summary of the finished record
  to the address in `FABRICATE_QA_EMAIL_TO`, via localhost `sendmail`
  (the summary on stdin), or via SMTP with `curl` when
  `FABRICATE_QA_SMTP_URL` is set (an `smtp://` or `smtps://` URL; a
  plain `smtp://` URL gets `--ssl-reqd`). The summary carries the
  request's identity, its verdict, the commit, the mode, the ref, and —
  on a fail — the scrubbed excerpt. It never carries the request's
  patch or a secret's value.

- **`webhook`** POSTs a scrubbed CloudEvents 1.0 JSON payload to the URL
  in the environment variable named by the reporter's `url_env`, via
  `curl` (`-X POST`, `Content-Type: application/json`, `--data-raw`).
  The payload has `specversion` `1.0`, `id` the request id, `source`
  `/fabricate/qa`, `type` `qa.finished`, `time` the current UTC time in
  ISO 8601, `datacontenttype` `application/json`, and `data` the
  `qa.finished` payload (request id, verdict, commit, mode, and the
  scrubbed excerpt on a fail). It never carries the request's patch or a
  secret's value.

The feed builders `qa::format_atom_feed` and
`qa::format_cloudevents_feed` render the finished records (those with a
verdict) as an Atom 1.0 XML feed or a CloudEvents 1.0 JSON array,
respectively: verdicts and scrubbed excerpts only, never the request's
patch, never a secret. They are pure, and L16b serves them over HTTP on
the remote control API: `GET /api/v1/feed.atom`
(`Content-Type: application/atom+xml`) and `GET /api/v1/notifications`
(`Content-Type: application/cloudevents-batch+json`), behind the same
Bearer check as `POST /api/v1/call` — a missing or wrong token, or an
empty server token, is answered 401 before the path is consulted, and a
non-GET on either feed path is 405. The feeds carry only the finished
records' verdicts and scrubbed excerpts, and answer 200 with an empty
feed when the selected project's config or QA records cannot be read.

The announcements: for `land.requested`, `land.queued` with at least
`request_id` (plus `slot` when that record is running, and
`shared_with` when it was deduplicated); for `qa.requested`,
`qa.started` with `request_id` and `slot` when that record (or the run it
shares) is running, otherwise `qa.deferred` with `request_id`, so the job
succeeds and the record stays queued. The operator routes the wake events
to the lane:

```toml
[qa]
enabled = true
slots = 3
background = ["fuzz"]
reserve_land_slots = 1

[[lanes]]
name = "qa"
slots = 3
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"
```

**Grinder job (L17).** When a started record's `jobs` include
`grinder`, the runner runs the static call-tree/DRY scan of the
scratch worktree, plus the coverage, the bench comparison, and the
defensive security audit, and records the result on the record (and on
every record that shares the run). `[qa.grinder] enabled = false` (the
default) records `grinder: {"status": "skipped", "reason": "grinder
disabled"}` with every detail field absent; otherwise the record
carries `grinder: {"status": "ran", "coverage_pct"?, "hotspots":
[...], "deep_calls": [...], "dry_dupes": [...], "bench_regressions":
[...], "security_findings": [...]}` with the detail fields set and the
reason absent. The static scan reads every regular file under the
scratch worktree whose extension is one of `rs`, `go`, `js`, `jsx`,
`ts`, `tsx`, `py`, `c`, `h`, `cpp`, `sh` (skipping the `.git` entry
and files that are not valid UTF-8), in relative-path order, strips
`//` and `/* */` comments (preserving newlines, so line numbers stay
stable), and tokenizes as maximal runs of `[A-Za-z0-9_.$]` plus one
token per remaining non-whitespace character, each with its 1-based
line. A function is a token `fn`, `function`, or `def` followed by an
identifier and `(`, its body the tokens after the parameters' `)` to
the matching `}` (to end of file when there is no `}`); nested
definitions are extracted too. A call is an identifier token
immediately followed by `(`, excluding the definition's own name and
the keywords `if`, `for`, `while`, `match`, `switch`, `catch`,
`return`, `fn`, `function`, `def`. `deep_calls` (sorted,
deduplicated) is the functions whose static call-chain depth exceeds
`[qa.grinder] max_call_depth` (default 12; the depth is `1 +` the
maximum depth of the defined functions called, unknown names
contributing 0, a memoized DFS with an on-stack cycle guard) plus the
functions on a call-graph cycle (a self-call or a reachability back to
itself); `hotspots` (sorted, deduplicated) is `deep_calls` plus the
functions with fan-out (distinct called names) of at least 10.
`dry_dupes` is the duplicated token blocks: over every file's token
stream, every window of exactly `[qa.grinder] dry_min_tokens` (default
40) tokens whose exact token sequence occurs at two or more distinct
`(file, start)` positions across all files — one entry per distinct
sequence, `tokens` the window size, `places` the sorted, deduplicated
`<relpath>:<line>` of every occurrence (the line of the window's first
token), entries in first-place order. `coverage_pct` is parsed from
`<scratch>/grinder-coverage.json` only when `[qa.grinder]
coverage` is true: first as a JSON object's numeric `coverage_pct`
(else its numeric `line_rate`), else the first line carrying a
`coverage_pct` or `line_rate` key followed by `:` or `=` and a
number; absent when the file is missing or unreadable, or no number
is found. `bench_regressions` is the metrics of
`<scratch>/grinder-bench.json` (a lenient JSON object; unknown keys
and non-numeric values ignored) — `p50_latency_ms`,
`p95_latency_ms`, `p99_latency_ms`, `peak_rss_kb`, `cpu_pct`, in that
fixed order — that exceed the saved main baseline
`<state_root>/state/qa/grinder-baseline.json` (the same lenient
shape) by more than 10% (strict: `actual * 100 > baseline * 110`),
each entry `{"metric", "baseline", "actual", "pct"}` with `pct` the
regression as a percentage over the baseline; `[]` when the bench
file or the baseline is missing, unreadable, or malformed, or no
metric exceeds. `security_findings` is the defensive local audit for
the configured `[qa.grinder] security_checks`, in config order (a
name the grinder does not implement produces no findings): `headers`
flags each of the four required headers (`Content-Security-Policy`,
`X-Content-Type-Options`, `X-Frame-Options`,
`Strict-Transport-Security`) absent case-insensitively from
`<scratch>/grinder-security/headers.json` as `missing
<Header-Name>`; `authz` flags each entry of the
`<scratch>/grinder-security/endpoints.json` array (lenient `{path,
protected, status, authenticated}`) in file order with `protected`
true, a `status` in 200..=299, and `authenticated` false as
`protected endpoint <path> answered <status> without credentials`;
`secrets` flags, in scanned-file order then line order, each scanned
line matching a secret-named key (`password`, `passwd`, `secret`,
`api_key`, `apikey`, `access_key`, `private_key`, `token`,
case-insensitive, whole word) assigned a quoted value that is not a
placeholder (`<...>`, all `x`/`X`/`*`, `changeme`, `change_me`,
`example`, `redacted`, `dummy`, `placeholder` case-insensitive, or a
value starting with `$` or containing `${`) as `hardcoded secret at
<relpath>:<line>: <name> = "[redacted]"` — the value is never
included, replaced by `[redacted]`; `owasp` flags, in scanned-file
order then line order, one finding per matched pattern per scanned
line containing `eval(` (pattern `eval`), or
`dangerouslySetInnerHTML` (pattern `dangerouslySetInnerHTML`), or a
SQL keyword (`select`, `insert`, `update`, `delete`, case-insensitive,
word boundary) together with a `+` outside quotes and at least one
quoted string (pattern `sql-concatenation`), as `<pattern> at
<relpath>:<line>`; a missing or malformed `headers.json` or
`endpoints.json` produces no findings for that check. Grinder findings
never fail a run and never change the verdict: a grinder-only record
(no `ci`) ends `passed` with verdict `pass`, and records whose jobs do
not include `grinder` carry no `grinder` field.

Tests: `crates/fabricate-core/tests/qa.rs` (the qa-stage scheduler: the
reserved land slot, the request path, and CI auto-detect of
`[[qa.checks]]`),
`crates/fabricate-core/tests/grinder.rs` (the grinder job: deep
recursion, hotspots, duplicated blocks, the skipped and absent
forms),
`crates/fabricate-core/tests/worker.rs` (handoff, exclusive claims,
replays, a slow reviewer does not block routing), the flow scenarios
[F6](flow/F6-spec-plan-grill.md) and [F7](flow/F7-coder-hooks.md).
