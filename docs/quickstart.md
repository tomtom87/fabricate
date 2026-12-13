# Quickstart (no GUI)

From a fresh clone to a ticket that has gone through spec lint, the grill, the
coder, the gate and the merge stage and is waiting for you with a review
packet. About five minutes, no GitHub account, no model, no network after the
clone.

**What is real and what is a stand-in.** The factory is real: the dispatcher,
the lanes, the out-of-process workers, the worktree, the lint, the grill, the
gate, the commit and push, the review packet. The three outside things are
scripts in [`examples/quickstart/tools/`](../examples/quickstart/tools/):

- `coder`: writes a failing test, then the fix, for a one-line function. It
  is not a model.
- `reviewer`: passes every plan. It is not a reviewer.
- `gh`: a fake GitHub CLI that logs its calls and opens nothing. The "remote"
  is a local bare git repository.

So this shows the shape and that every piece is wired. It does not show that a
model can write your code ([what is proven, and what is not](proven.md)).

You need Rust 1.89 or newer, `git` 2.x, and `sh`, on Linux or macOS (the
workers and the watchdog are Unix-only).

All of this is run by [`scripts/quickstart.sh`](../scripts/quickstart.sh), and
the F15 flow test runs that script (and checks that every `fabricated` command
on this page is a line in it), so the page does not drift from what is tested.

## 1. Build

```sh
git clone https://github.com/tomtom87/fabricate.git
cd fabricate
cargo build --release -p fabricate-daemon
export PATH="$PWD/target/release:$PATH"
```

(The repository is private for now; clone it however you have access.)
`fabricated` is the one binary. Check it: `fabricated` with no arguments prints
its usage.

## 2. Make the demo factory

```sh
scripts/quickstart-setup.sh ~/fabricate-demo
cd ~/fabricate-demo
```

That makes, in `~/fabricate-demo`:

| Path | What |
|---|---|
| `fabricate.toml` | the factory: one host, seven lanes, the routes between them |
| `checkout/` | the demo project, a git repo with one commit: `specs/add.md`, `plans/add.md`, a stub `src/add.sh` |
| `remote.git/` | a local bare repo, `checkout`'s `origin` |
| `tools/` | the scripted coder, reviewer and `gh` |
| `settle` | runs the dispatcher and every worker until nothing is left (see below) |

Read `fabricate.toml`: it is commented. The shape is a **lane** per scarce
resource and a **route** per event kind. Paths in it are relative to the file,
and `fabricated` reads `./fabricate.toml` unless you pass `--config`. State
(events, lanes, work orders, plans, review packets) goes under `factory/`.

Look at the machine:

```sh
fabricated probe
```

It reports git's version, the filesystem and the worktree backend it would
use. The demo says `plain` (ordinary `git worktree add`); `git-coworktree` is
used when you ask for it and the disk can do copy-on-write.

## 3. Open a ticket

```sh
fabricated open T-1
fabricated drain
```

`open` writes a `ticket.opened` event into the inbox. `drain` is the
dispatcher: it takes the events waiting, routes them, and here makes a
worktree for `T-1` on the branch `fabricate/T-1` (`ls worktrees`).

## 4. Spec: lint

```sh
fabricated lint checkout/specs/add.md
fabricated emit spec.saved --payload '{"spec":"specs/add.md"}'
./settle
```

`lint` checks a spec against the format and size limits on its own
([specs.md](specs.md)). `emit` is what a planner or a hook does when a spec is
saved. `settle` prints one line for each stage that ran, in order:

```text
spec-lint: spec.linted
```

`settle` is the dispatcher and the workers one pass at a time, so you can see
each step. Run for real they are long-running: `fabricated run`, and one
`fabricated work <lane>` per lane (section 8). A worker is a separate process,
so a slow coder or reviewer holds only its own lane. Set `SETTLE_RAW=1` to see
each stage's full JSON.

## 5. Plan, grill, code, gate, merge

```sh
fabricated emit plan.saved --payload '{"plan":"plans/add.md"}'
./settle
```

One event, and the factory carries it the rest of the way:

```text
grill: plan.approved
code: code.done
gate: gate.passed
merge: pr.opened
plant-manager: pm.review.requested
```

- **grill**: the static checks against the real checkout, then a fresh
  reviewer process (the scripted one) for the round. Its verdict, round
  history and objections go into `plans/add.md` and `factory/state/plans/`.
- **code**: the coder runs in `worktrees/T-1` twice, first to write the test
  (`FABRICATE_PHASE=test`), which must fail, then to make it pass. A retry
  after that red proof skips the test phase and runs only the code phase.
  Hooks and the acceptance test run after.
- **gate**: checks the change without touching it: the acceptance test, that
  every changed file is one the spec lists, and the blast radius.
- **merge**: commits only the spec's files on `fabricate/T-1`, pushes the
  branch to `remote.git`, and opens the pull request, through the fake `gh`
  (`cat tools/gh.log`). Fabricate does not merge into `main`; that is for a
  person.
- **plant-manager**: sees `pr.opened` and writes the review packet.

## 6. See the review packet

```sh
ls factory/state/plant-manager/T-1
fabricated pm brief T-1
```

`packet.json` is the machine-readable packet (spec, plan, grill history, gate
results, diff summary, test output); `briefing.md` is the same for a person
or for your own review CLI: `fabricated pm brief T-1` prints it (add
`--shareable` to leave your local paths out). `pm.review.requested` landed on
the `operator` lane, which is you. Fabricate runs none of the Claude, Grok
Build, Codex or Gemini CLIs for this and needs no key: you hand the briefing
to the one you use, interactively, if you want a second opinion
([plant-manager.md](plant-manager.md)).

See where the whole factory stands:

```sh
fabricated state
```

One JSON object: each lane's running and queued jobs, the tickets, the plans
and their rounds, the merges and pull request numbers, the review awaiting
you, and the work-order counts.

## 7. Decide, and close

```sh
fabricated pm decide T-1 approve --note "adds two numbers, as specced" --by you
./settle
```

`approve`, `revise` (back to the coder with your note, then back for review)
or `respec` (to the operator lane): each is an event, routed by config. The
decision is recorded in `factory/state/plant-manager/T-1/record.json`, and
nothing is posted to the forge. See the branch the coder made:

```sh
git -C checkout log --oneline fabricate/T-1
```

Then close the ticket:

```sh
fabricated close T-1
fabricated drain
```

That removes the worktree and keeps the branch. A last check that nothing is
stuck:

```sh
fabricated watchdog
```

`{"watchdog":"ok", ...}` means no order is stuck active, running too long, or
waiting in a lane with no worker ([watchdog.md](watchdog.md)). Run it from
whatever health check you already have; it reports and, only with `--requeue`,
puts back an order whose worker has died. It never kills anything.

## 8. Run it live

Everything above ran one pass at a time. The same factory, running and
reacting to events as they arrive, is a daemon and a worker per lane, each in
its own terminal:

```sh
fabricated run
fabricated work specs
fabricated work grill
fabricated work coder
fabricated work gate
fabricated work merge
fabricated work plant-manager
```

Then `open`, `emit` and `pm decide` from another terminal as before; the
factory does the rest with no polling ([workers.md](workers.md)). Start from a
fresh demo to try it (`scripts/quickstart-setup.sh` wants an empty directory):
`scripts/quickstart.sh live` does exactly this and checks it.

## 9. Make it yours

- **A real coder.** Set `[coder] command` to a program that reads the brief on
  stdin and edits the worktree. [coder.md](coder.md) has the contract and the
  hooks. A real model is not bundled.
- **A real reviewer.** Set `[grill] reviewer`. It gets the prompt, spec and
  plan on stdin and prints `{"pass": bool, "objections": [...]}`.
- **A real forge.** Drop `[tools] gh`, point `[repo]` at your repository and
  give `[merge]` a token ([merge.md](merge.md)). **That opens real pull
  requests**: try it on a scratch repository first.
- **Your machine.** `fabricated wizard` profiles it and recommends a setup
  ([wizard.md](wizard.md)); `fabricated recipe check` and `run` test a
  recipe ([recipes.md](recipes.md)).
- **Gates and guards.** [gates.md](gates.md), [readiness.md](readiness.md).

## If it does not work

- `scripts/quickstart.sh` runs all of this on a scratch factory and says which
  step failed and what it expected.
- A step that prints nothing from `settle` found nothing waiting: check
  `fabricated state` for the lane and `factory/inbox/rejected/` for an event
  Fabricate refused (each has a reason).
- `fabricated ...` not found: the `export PATH=...` in step 1 is per shell.
