# Recipes

A recipe is a setup you can **check** and **run** instead of read and trust.
It pins what it was made with, names the hardware tier it targets, and carries
a benchmark and canary it has to pass. Running it gives a result report that
someone else can verify and reproduce.

No telemetry is involved. Nothing in this harness sends anything anywhere;
sharing a result report is the operator's own act. Whether and how optional
anonymous telemetry ever ships stays Tom's open decision (PLAN §8).

```text
fabricated recipe check  <recipe>
fabricated recipe run    <recipe> [--out FILE] [--work DIR] [--keep] [--config FILE]
fabricated recipe verify <recipe> <report.json>
```

`<recipe>` is a directory holding `recipe.toml`, or the file itself. These
commands need no factory config of your own and no running daemon. The
shipped example is [`recipes/baseline-cpu-only/`](../recipes/baseline-cpu-only/),
shown in [F12](flow/F12-recipes.md).

## The format

`recipes/<name>/recipe.toml`, schema 1. Unknown fields are errors, and every
schema error is reported at once.

```toml
schema = 1
name = "baseline-cpu-only"            # lowercase letters, digits, "-"
description = "Floor recipe: ..."
tier = "cpu-only"                     # cpu-only | homelab | workstation | multi-gpu

[pins]
fabricate = "0.0"                     # the Fabricate this recipe was made with
[pins.tools]
git = ">=2.20"                        # or { version = "2.47", program = "/opt/git/bin/git" }
[[pins.models]]                       # none are bundled; hash a file you already have
name = "local-classifier"
path = "models/x.gguf"                # relative to the recipe
sha256 = "<64 hex digits>"
[[pins.configs]]                      # files in the recipe directory, by content
path = "fabricate.toml"
sha256 = "<64 hex digits>"

[run]
config = "fabricate.toml"             # the factory config `recipe run` uses; must be pinned

[benchmark]
kind = "wizard"                       # the wizard's flow check and canary
cpu_work_millions = 5                 # optional overrides of the [wizard] settings
ram_buffer_mb = 8
disk_bench_mb = 4
small_files = 50
flow_runs = 3
canary = true                         # must not be false
flow_commands = [["./scenario.sh"]]   # optional extra scenarios

[expect]                              # optional minimums, all at least
min_single_mops = 1
min_multi_mops = 1
min_copy_mb_s = 1
min_write_mb_s = 1
min_small_files_per_s = 1
```

**Version pins.** `>=2.20` is at least. `=2.47.3` or a bare `2.47` pins the
components it names (`2.47` matches `2.47.3`). A tool's version is the first
`X.Y` in the output of `<program> --version`. A tool that is not on the machine
fails its pin and says "not found".

**Config and model pins** are SHA-256 hashes (lowercase hex). Config paths are
relative to the recipe, with no `..`; `[run] config` must be one of them, so a
recipe only runs inputs it pins. A model is pinned by the hash of a file the
operator already has. If the file is not there the pin fails and says so;
Fabricate bundles no model.

**Tier.** The recipe names the lowest tier it targets. A machine at that tier
or above can pass; a machine below it fails with a reason, but the measured
numbers are still in the report. Tiers are the wizard's documented defaults
([wizard.md](wizard.md)).

**Benchmark.** `kind = "wizard"` runs the same profile, flow check and canary
as `fabricated wizard`, with the recipe's settings, in a scratch factory. The
canary drives a ticket through the coder harness and merge hooks into a local
bare remote, so it needs `git` and a working disk, nothing else.
`flow_commands` run **arbitrary commands**: read a recipe from someone else
before you run it. `recipe check` prints them.

## check

Reads only. Confirms the schema, then every pin against this machine, one JSON
line per pin (`found`, `ok`, `note`) and a summary with the recipe's SHA-256,
the Fabricate version and the extra commands the benchmark would run. Exits
non-zero on a bad schema or any pin that does not hold.

## run

`recipe run` is the `recipe` stage with a CLI around it: it emits
`recipe.requested`, then runs the dispatcher and the recipe lane's worker until
the events have run their course (no timers), and the stage answers
`recipe.passed` or `recipe.failed` with the report. Scratch work goes in a work
directory (`--work`, else a temporary one that is removed unless `--keep`).
Choose the disk deliberately: the copy-on-write result and the disk numbers
describe the disk the work directory is on. The report is written to `--out`
(default `<name>.result.json`). Exit status is non-zero unless the recipe
passed.

The pins are checked first. If one fails the benchmark is **not run**, and
the report says so.

Next to a running daemon the same thing works by events: route
`recipe.requested` to a lane with `stage = "recipe"`, run
`fabricated work <lane>`, then `fabricated emit recipe.requested --payload
'{"recipe": "/path/to/recipe", "out": "/path/for/report.json"}'`. The report is
also kept in `state/recipes/<name>.json`. The benchmark runs in a scratch
directory under the factory's worktrees root (the same disk, so the
copy-on-write result applies), with its own state root: the factory's
`machine.json` and wizard report are left alone, and the scratch is removed
afterwards, even when the run fails.

## The result report

`fabricate.recipe-result.v1`, JSON:

| Field | What |
|---|---|
| `recipe` | name, SHA-256 of the recipe file, target tier |
| `fabricate_version` | the build that ran it |
| `verdict`, `reasons` | `pass` or `fail`, and why |
| `pins` | each pin: wanted, found, ok |
| `machine` | hardware (CPU, RAM, disk, GPU), the tier reached and why, git version, filesystem, copy-on-write backend, whether coworktree savings apply |
| `benchmark` | flow check (runs, failures, per-command ms), canary (each step, ok, ms) |
| `expectations` | each `[expect]` minimum: wanted, got, ok |
| `timings` | pins, profile, verify, total (ms) |
| `digest` | SHA-256 seal over everything above |

There are no paths, user names or host names in it, and no command output.
The CPU model string and sizes are in it, because that is the machine profile.

**Verify.** `recipe verify <recipe> <report>` checks that: the seal matches
(nothing was edited after it was written); the report is for this exact recipe
file; it holds the recipe's pins; the expectations and the verdict follow from
the numbers it records. It exits non-zero if any of that fails, and also if the
report is consistent but a fail. This makes a report **tamper-evident**. It is
not authenticated: anyone can write a self-consistent report by hand. What
makes a result believable is **reproducing** it: run the recipe on your own
machine and compare, which is what the pins and the fixed settings are for.
Timings vary from run to run; the verdict, tier and pins should not.

## The sbak-assurance calibration set

[`recipes/sbak-assurance/calibration.json`](../recipes/sbak-assurance/calibration.json)
is a sealed calibration set for the defect scorer: a list of fixtures (a name
and a content) and a list of labels (a fixture and a class, a defect class or
`clean`). The shipped set carries one seeded fixture per defect class —
`assert-a-constant`, `non-covering-test`, `stub-passes-assembled` and
`false-na` — plus a clean fixture. It is checked by
`calibration::check_set` and scored by `calibration::score` in
`fabricate-core`, and `fabricated calibrate` runs the configured `[grill]`
reviewer over it, blind.

**The format.** `calibration.json`, schema 1. Unknown fields are errors.

```json
{
  "schema": 1,
  "name": "sbak-assurance",
  "seal": "<64 hex digits>",
  "fixtures": [ { "name": "fixture-001", "content": "..." } ],
  "labels":   [ { "fixture": "fixture-001", "class": "assert-a-constant" } ]
}
```

**The seal.** `seal` is the SHA-256 of the set's compact JSON (keys sorted)
without the `seal` field, so any edit to a fixture or a label breaks it. A set
that does not seal is refused.

**The bindings.** `check_set` verifies the seal, then the bindings, reporting
every error at once:

- every label resolves to a fixture;
- every fixture is claimed by exactly one label — not none, not two;
- no fixture's content carries an answer token (`expected:`, `must-flag`) or,
  when seeded, its own class name;
- no fixture's name carries a class token (a defect class, not `clean`).

A fixture that named or spelled its own class would let a scorer cheat, so such
a set is refused rather than scored. Every `check_set` error names the set
file and the reason, so a refused set says where and why.

**The scorer.** `score` takes one verdict line per fixture,
`<fixture>: <class or clean>`, and compares them against the sealed labels. It
reports `seeds` (seeded fixtures), `caught` (seeded fixtures called back with
their class), `missed` (the names of the seeded fixtures not caught, sorted),
`clean` (clean fixtures called back clean), `false_alarms` (the names of the
clean fixtures called back with a class, sorted), and `fnr` (the
false-negative rate, `missed / seeds`). It is deterministic: it walks the
fixtures in set order, with no clock, no timers, no polling. A verdict line
that is malformed, names an unknown fixture, names a class the set does not
label (an error that names the class), or is duplicated is an error, as is a
wrong number of lines.

**The reviewer.** `fabricated calibrate [--set <file>]` runs the configured
`[grill]` reviewer once, blind, over the set (the default
`recipes/sbak-assurance/calibration.json`, relative to the working directory,
which is the checkout). The prompt lists every fixture by name and content in
set order plus the allowed answers — `clean` and each labelled class, each
once, sorted — and never the labels, the seal or any fixture's class. The
reviewer's reply is kept to its `<fixture>: <class or clean>` lines and
scored against the sealed labels; the command prints one JSON object with the
verdict lines and the score. It exits non-zero, with the error on stderr,
when no `[grill] reviewer` is configured, the set fails `check_set`, the
reviewer is missing or fails (the error names the command), or the verdicts
are not scoreable. It is deterministic — no clock, no timers, no polling —
emits no event and changes no ticket, plan or gate. The deterministic,
commit-bound HTML assurance receipt is written beside the Plant Manager
packet; see [plant-manager.md](plant-manager.md).

## Not yet

- Only `kind = "wizard"` benchmarks exist. A recipe that benchmarks a local
  model needs the model harness (not built; none is bundled).
- Signing reports (so a verifier can trust who ran one) is not built.
- Telemetry: not built, and not started. See PLAN §3.12 and §8.
