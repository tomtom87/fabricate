# System 1

System 1 is a fast, local classifier or decision engine that the factory can
ask, in the spirit of Jev: cheap, quick judgements next to the slower,
deliberate ones (the grill, a person). For now it is asked by the gate's
`system1` check ([gates.md](gates.md)).

**Fabricate ships an adapter, not a model.** Whether it ever bundles an
engine is Tom's open decision (PLAN §8, "System 1 packaging"). Nothing here
downloads, bundles or calls a model, and no network is used by the core.

## The interface

`fabricate_core::system1::System1`:

```rust
pub trait System1 {
    fn name(&self) -> &str;
    fn decide(&self, q: &Question) -> Result<Decision, String>;
}
```

A `Question` has a `task` (`gate` for now; the shape is general so other fast
decisions, such as classifying an issue or routing a ticket, can use it), the
`ticket`, the `spec` and the files it lists (`spec_files`), the files the
change touches (`changed`), `stats` (files, code files, test files, lines
added and removed) and the gate `checks` that ran before it with their status.

A `Decision` is a `verdict` (`pass`, `fail` or `hold`), a `confidence`
(0–100), a `reason`, and the `engine` that decided.

An engine that errors returns `Err`. It is never read as a pass: the gate
holds the change (or fails it, with `[system1] on_error = "fail"`).

## Adapters

```toml
[system1]
adapter = "rules"            # default; or "command"
hold_paths = [".github/", "docs/ci/"]
hold_over_lines = 400        # default, not measured
# on_error = "hold"          # default; or "fail"
```

### `rules` (built in, the default)

Deterministic rules, no model, and every reason starts `rule-based:`:

1. **Fail** if an earlier gate check failed.
2. **Hold** if the change touches a `hold_paths` prefix.
3. **Hold** if more than `hold_over_lines` lines changed (a default, not
   measured).
4. **Hold** if the change only removes code.
5. Otherwise **pass**, at confidence 60, saying that rules judge shape, not
   intent.

### `command` (a local engine)

This is how a local-hosted engine plugs in. Fabricate runs the program,
writes one question to its stdin as JSON, and reads its decision from stdout:

```toml
[system1]
adapter = "command"
command = ["/opt/jev/bin/fabricate-adapter", "--model", "local-small"]
```

Protocol `fabricate.system1.v1`. Input, one JSON object:

```json
{"protocol": "fabricate.system1.v1", "task": "gate", "ticket": "T-12",
 "spec": "specs/add.md", "spec_files": ["src/add.sh", "tests/add.sh"],
 "changed": ["src/add.sh", "tests/add.sh"],
 "stats": {"files": 2, "code_files": 1, "test_files": 1, "lines_added": 3, "lines_removed": 1},
 "checks": [{"name": "acceptance", "status": "pass"}]}
```

Output: anything, with the decision as the last line that is a JSON object:

```json
{"verdict": "pass", "confidence": 91, "reason": "small, tested change"}
```

`verdict` is required (`pass`, `fail` or `hold`); `confidence` is clamped to
0–100; `reason` is shown in the gate report. A non-zero exit, no JSON line, or
an unknown verdict is an error (the gate holds).

The program can be a thin script that forwards the question to a local
engine's own API (a model server on localhost, for example) and maps its
answer back. Keep it local: the question includes file paths and the spec
name. Fabricate does not time the engine out (RULES.md §1); a hung engine is
a job for the external watchdog.

### Writing an in-process adapter

Implement `System1` and add it to `system1::engine_for`. Prefer `command`
unless the engine is a Rust library: it keeps models and their runtimes out
of the factory's process and its build.

## Not built

- A bundled engine (an open decision).
- Uses of System 1 beyond the gate (issue classification, routing).
- Calibration of confidence against outcomes; the gate uses the verdict only.
