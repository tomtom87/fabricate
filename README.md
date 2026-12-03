# Fabricate

Software fabrication — your manufacturing plant for software.

Fabricate is a self-hosted **software factory**. It is a rock-solid headless
daemon in Rust, plus a beautiful cross-platform desktop app that you log into
to run and manage the plant. It is not a terminal-only or TUI-only product.

The factory bakes in engineering habits learned building a production pipeline
(Thicket): event-driven work, small specs, plans grilled by a fresh reviewer
before coding, git worktrees, test-first hooks, and a flow test as the
definition of done. Frontier tools you already subscribe to — Claude, Grok
Build, Codex, Gemini — slot in as an interactive **Plant Manager** review and
check-in layer, through each tool's official CLI. There are no forced
headless API-billing loops.

This repository is the start of that project. It is intentionally a plan and
a skeleton, not an implementation.

## Status

- **Early.** The agreed product plan is in [docs/PLAN.md](docs/PLAN.md).
  There is no usable daemon or GUI yet.
- **Private.** The repo stays private until Tom decides to publish it.
- **Licence.** [MIT](LICENSE). Copyright (c) 2026 Tom Whitbread.

Factory defaults that Fabricate will follow, and will install into repos it
manages, live in [docs/RULES.md](docs/RULES.md). Community recipes will live
in [recipes/](recipes/).

## Intended shape (not built yet)

- A Rust core and headless daemon.
- A cross-platform desktop GUI, starting with an isomorphic stack such as
  Tauri on that Rust core.
- A setup wizard that benchmarks and tunes the machine, then verifies
  stability with the flow check and canary.
- A repo readiness gate before autonomy is turned on.
- `git-coworktree` as the default worktree command, with a fallback to plain
  `git worktree add` when the disk or git version cannot do copy-on-write.
- First-class gates, including support for a local-hosted Jev-style System 1
  engine.
- A community `recipes/` directory of machine-verifiable setups.

See the [milestone plan](docs/PLAN.md#7-milestone-plan) for the path from
this empty-repo foundation to a usable v1.

## Licence

This project is licensed under the MIT License. See [LICENSE](LICENSE).

Third-party tools Fabricate may invoke, such as
[git-coworktree](https://github.com/dwisiswant0/git-coworktree) (Apache-2.0),
keep their own licences.
