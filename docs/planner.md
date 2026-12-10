# The planner

```toml
[planner]
command = ["my-planner"]   # any program: prompt on stdin, a spec (markdown) on stdout
max_attempts = 2

[[lanes]]
name = "planner"
slots = 1
stage = "planner"

[[routes]]
kind = "issue.fetched"
lane = "planner"
```

`fabricated issue <number> [--ticket T]` fetches an issue of the configured
`[repo]`, emits `issue.fetched`, and also opens the ticket
(`ticket.opened`, so the next drain makes its worktree; `--no-open` skips that)
and reports `"opened": true|false`. The planner stage turns it into a linted
spec, revising in place with the lint findings. See [specs.md](specs.md) for
the format and [flow/F16-planner.md](flow/F16-planner.md) for what is shown.
The planner never has to be a model: the example in `examples/qwen-coder/` can
be pointed at one the same way.
