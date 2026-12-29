# Qwen Code as the coder (a real-model run)

Fabricate binds to no vendor: `[coder] command` is any program that reads the
brief on stdin and edits the working directory, with `FABRICATE_PHASE=test|code`.
[`examples/qwen-coder/qwen-coder`](../examples/qwen-coder/qwen-coder) adapts
that contract to the Qwen Code CLI (a prompt argument, headless, `--approval-mode
yolo`); `QWEN_CODER_CMD` names the CLI (default `qwen`) and `QWEN_CODER_ARGS`
adds flags. [`remote-coder`](../examples/qwen-coder/remote-coder) runs any coder
command on another machine over ssh: it ships the worktree (tracked and untracked files git does not ignore, plus `.fabricate/` with the brief; not `.git` and not gitignored build output such as `target/`),
runs the command there with the brief and the `FABRICATE_*` env, and copies
changed, new and deleted files back. For a grill review (when
`FABRICATE_GRILL_ROUND` is set), it first appends a short report on the factory
host — the machine it runs on, where tests and gates run — under a
`## Factory host` heading: the OS/arch and which of a fixed list of commands
and python3 modules are available. The reviewer is told to judge tool
availability from that report, not from the remote host it reviews on, so an
older separately installed reviewer still receives the facts; no env contents,
PATH values, hostnames, paths, or probe output are included, and every other
run forwards stdin byte-for-byte. Their tests are
`examples/qwen-coder/test.sh` and `test-remote.sh` (fake CLI, fake ssh; no model,
no network). A working config is
[`fabricate.example.toml`](../examples/qwen-coder/fabricate.example.toml).

Both wrappers and both test scripts were written by Qwen Code itself, from
small specs (the one bug found in `remote-coder`, real `ssh` swallowing the
brief on stdin, was sent back to Qwen as a second spec).

## The run (2026-12-10, one machine)

The quickstart demo factory (`add 2 3` prints 5, scripted reviewer, fake `gh`,
local bare remote) with only the coder replaced: `remote-coder` to a Linux host
running Qwen Code 0.28.4 against a Qwen3 27B llama.cpp server. No hooks were
loaded in Qwen's home. Started about 16:50 ICT, `pr.opened` at about 17:25.

| Attempt | What happened |
|---|---|
| 1 | Briefing, test-first (red proof recorded: the test failed as required), code, end-of-task: all ran. Failed at `tdd`. Qwen's `add` was right, but it wrote `tests/add.sh` as bash (`BASH_SOURCE`, `source`, `local`) and the demo's `test = ["sh", ...]` runs it under dash: "Bad substitution", "source: not found". Nothing told Qwen the project was POSIX sh. A brief problem, not a coding one. |
| 2 | Fabricate re-ran in the same worktree with attempt 1's failure and output in the brief. Qwen rewrote the test as POSIX sh (`. "$TEST_DIR/../src/add.sh"`) and the acceptance test passed. `code.done` with checks briefing, test-first, coder, end-of-task, tdd. |

Then, unchanged: gate passed (acceptance, spec conformance, blast radius 2 files
+29 -1), merge committed on `fabricate/T-1` and opened a (fake) PR #1,
`pm.review.requested`. Nobody edited Qwen's output.

What this shows: the coder contract works with a real model, test-first red
proof included, and revise-in-place used the failure output to recover. What it
does not: one trivial ticket, one model, one machine; a first-attempt miss
caused by an under-specified brief; roughly 35 minutes for a one-line function
(Qwen "thinks" at high effort on a shared server, so time is not a benchmark);
no real reviewer or real forge in this run.

Lesson recorded in the example: tell the coder the test language and runner in
the spec or in a `[hooks] briefing` command.

## The planner and one issue, end to end (2026-12-10)

`qwen-planner` is the same adapter for `[planner] command` (prompt on stdin, the
spec on stdout), also written by Qwen. One real issue went through, with
`remote-coder` sending both Qwen jobs to the Linux host:

1. **Issue.** A throwaway issue was created in the then-private repository
   (`tomtom87/fabricate#3`, "qwen-coder: print usage on --help") and read with
   the real `gh` 2.103.0 through `fabricated issue 3`. A missing issue (9999)
   came back as `fabricated: GraphQL: Could not resolve to an issue ...`, exit 1,
   nothing written. The issue was closed afterwards.
2. **Spec.** Qwen as planner, 12 min 4 s, wrote `specs/qwen-coder-help.md`. It
   passed lint on the **first** attempt (no retry, no escalation), one
   behaviour, two files, one failing-first acceptance test. A first try of this
   run failed before reaching Qwen, because my setup chain stopped on an ssh
   timeout and left a placeholder command in the config: the job finished
   `error`, nothing was written, and the issue was fetched again.
3. **Plan and grill.** I wrote the two-step plan by hand (Fabricate has no plan
   writer yet). The grill's reviewer was the scripted pass-all one, **not** a
   model, so "grill approved" shows only the wiring.
4. **Code.** Qwen as coder, attempt 1: briefing, test-first, coder,
   end-of-task and tdd all passed, `code.done`. The brief had a `[hooks]
   briefing` line saying tests are bash run as `bash <file> <name>` (the lesson
   from the first run). It added `--help`/`-h` to `qwen-coder` and
   `examples/qwen-coder/test_help.sh`; the gate passed (acceptance, spec
   conformance, 2 files +102). I copied those two files into the repository;
   the merge stage was **not** run (the trial checkout's `origin` was a local
   directory).

## One issue, end to end, with Qwen writing the plan too (issue #4, 2026-12-11)

A second throwaway issue (`tomtom87/fabricate#4`, "qwen-planner: print usage on
--help") went from the forge to a pull request. The trial factory is
`planner-e2e2`: the real `gh` reads the issue, pull requests are answered by a
fake `gh`, and the remote is a local bare repository, so nothing was pushed to
GitHub. Every model step ran on the Linux host through `remote-coder`.

| Step | Who | Result |
|---|---|---|
| issue | real `gh` | `issue.fetched`, and the ticket `GH-4` was opened by `fabricated issue` |
| spec | **real Qwen**, planner | `spec.saved` on attempt **2** (attempt 1 failed lint), then `spec.linted` |
| plan | **real Qwen**, plan writer | `plan.saved` on attempt **2** (attempt 1 failed the plan check) |
| grill | **real Qwen**, reviewer | approved, round 1, no objections |
| code | **real Qwen**, coder | `code.done`, attempt 1 |
| gate | Fabricate | `gate.passed` |
| merge | Fabricate, fake `gh`, local bare remote | commit `07f9e95` on `fabricate/GH-4`, `pr.opened`, then `pm.review.requested` |

The three `plan.saved` emissions mentioned in the logs are one saved plan plus
my two manual re-emissions of `plan.saved` to re-run the grill. The grill had
two reviewer failures first:

1. `remote-coder` forwarded no `FABRICATE_*` variables
   (`compgen -v 'FABRICATE_*'` is a prefix match, so it listed nothing), so the
   reviewer saw no `FABRICATE_GRILL_ROUND` and exited silently, as its start-up
   check is supposed to. Its test passed falsely because the fake `ssh` ran in
   the caller's environment. Qwen fixed the script and made the test use a
   scrubbed environment; the new test fails against the old script.
2. An ssh/Tailscale blip (a 502 from the relay).

Neither was a verdict of the reviewer. After both, the reviewer answered pass.

Limits: one small issue, one model, one machine; both spec and plan needed two
attempts; the pull request is fake; no person reviewed the plan or the code
besides me, who read the diff briefly. Commit `07f9e95` (2 files, +103) is in
the repository.
