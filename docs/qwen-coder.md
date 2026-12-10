# Qwen Code as the coder (a real-model run)

Fabricate binds to no vendor: `[coder] command` is any program that reads the
brief on stdin and edits the working directory, with `FABRICATE_PHASE=test|code`.
[`examples/qwen-coder/qwen-coder`](../examples/qwen-coder/qwen-coder) adapts
that contract to the Qwen Code CLI (a prompt argument, headless, `--approval-mode
yolo`); `QWEN_CODER_CMD` names the CLI (default `qwen`) and `QWEN_CODER_ARGS`
adds flags. [`remote-coder`](../examples/qwen-coder/remote-coder) runs any coder
command on another machine over ssh: it ships the worktree (without `.git`),
runs the command there with the brief and the `FABRICATE_*` env, and copies
changed, new and deleted files back. Their tests are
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
