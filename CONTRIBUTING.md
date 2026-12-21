# Contributing to Fabricate

Thank you for wanting to help. Fabricate is a Rust project at the v0.1.0
release, under the [MIT License](LICENSE): a headless daemon and CLI, an
MCP server, and a Tauri desktop app.

The repository is public at
[https://github.com/tomtom87/fabricate](https://github.com/tomtom87/fabricate);
contributions, issues and pull requests are welcome there.

## Before you write code

1. Read [docs/PLAN.md](docs/PLAN.md) and [docs/RULES.md](docs/RULES.md).
2. Keep slices small: one behaviour, at most two non-test code files, with
   a flow-test scenario for any new path.
3. Do not add timers, cron, or polling inside the factory core. Ask what
   event should start the work.
4. Never commit secrets, tokens, or real repository contents from a user's
   machine.

## How this repository is developed

These are working rules for people building Fabricate itself, not product
defaults for end users:

- No Cursor cloud agents.
- Never print secrets.
- Commit as `Tom <tom@gript.co.uk>` when landing work for this repo's owner.
- Plans and rejected plans stay in the repo; revise them, do not delete them.

## Licence of contributions

By contributing, you agree that your contribution is licensed under the MIT
License, and that the copyright notice in [LICENSE](LICENSE) is retained.
