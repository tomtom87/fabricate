# Fabricate

<div align="center">

<img src="docs/assets/fabricate-logo.png" alt="Fabricate logo: a pixel-art 10-Sefirot tree beside the 8-bit FABRICATE wordmark" width="560">

**Bring any agent. Run one factory.**

The open-source toolkit that ties your agents, CI, and QA together across every stack and platform — desktop, mobile, or self-hosted, on your hardware or theirs.

*Unified. Consistent. Collaborative. Quantified. Fabricated.*

Fabricate handles fuzzing, scoping, benchmarking, ideation, reporting, and delegation in a departmentalized fashion — each discipline on its own lane, ready for the post-quantum era as convergence to singularity beckons.

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.89%20or%20newer-orange.svg)](https://www.rust-lang.org)
[![Status](https://img.shields.io/badge/release-v0.3.1-green.svg)](https://github.com/tomtom87/fabricate/releases/tag/v0.3.1)
[![Docs](https://img.shields.io/badge/docs-read%20the%20docs-blue.svg)](https://fabricate.readthedocs.io/en/latest/)

[Quickstart](#quickstart) · [Features](#features) · [Architecture](#architecture) · [Desktop](#desktop) · [Docs](#docs) · [Roadmap](#roadmap)

</div>

<p align="center"><img src="docs/assets/fabricate-demo.gif" alt="Fabricate desktop app walkthrough" width="900"></p>

<p align="center"><em>The desktop app moving through the Factory Floor, Review &amp; Gates, Code Graph, Config &amp; Plugins, the Wizard, and the Add Remote Daemon dialog.</em></p>

Fabricate is a self-hosted, autonomous, event-driven, local-first software
factory, written in Rust, with a CLI and headless daemon (`fabricated`), an
MCP server, and a Tauri v2 desktop app. Work moves on events: zero timers,
zero polling, zero hidden agent loops in the core. Frontier tools you already
subscribe to — Claude, Grok Build, Codex, Gemini — slot in as an interactive
**Plant Manager** review and check-in layer, through each tool's official CLI.
There are no forced headless API-billing loops.

The factory bakes in engineering habits learned building a production
pipeline (Thicket): event-driven work, small specs, plans grilled by a fresh
reviewer before coding, git worktrees, test-first hooks, and a flow test as
the definition of done.

## Features

- **Factory Floor (desktop):** live lanes, tickets and an attention banner — [docs/gui.md](docs/gui.md)
- **Review & Gates:** the Plant Manager review queue, held gates, approve / revise / respec — [docs/gates.md](docs/gates.md), [docs/plant-manager.md](docs/plant-manager.md), [docs/gui.md](docs/gui.md)
- **Code Graph:** an interactive layered dependency graph — [docs/gui.md](docs/gui.md)
- **Config & Plugins:** a structured config form with dry-run and save, and plugin toggles — [docs/gui.md](docs/gui.md)
- **Hardware Wizard** with LAN detection and a Network Probe (single host, `host:port`, CIDR, ranges, lists, auto-detected LAN subnets) — [docs/wizard.md](docs/wizard.md)
- **Remote daemon connections:** connect the desktop app to a daemon on another machine, with Bearer, Basic or no auth, a Test connection button, and HTTPS support — [docs/gui.md](docs/gui.md)
- **Specs, plans and grill; coder hooks; merge hooks and PRs; the repo readiness gate; the outside watchdog; recipes** — [docs/specs.md](docs/specs.md), [docs/coder.md](docs/coder.md), [docs/merge.md](docs/merge.md), [docs/readiness.md](docs/readiness.md), [docs/watchdog.md](docs/watchdog.md), [docs/recipes.md](docs/recipes.md)
- **MCP server** so agent CLIs can drive the factory — [docs/mcp.md](docs/mcp.md)
- **Secrets by reference only** (env or file), never stored values.
- **Event-driven core:** zero timers, zero polling.

## Architecture

```mermaid
flowchart LR
  Ticket --> Spec --> Plan --> Grill --> Code --> Gates --> PM["PM Review"] --> PR
```

A headless daemon (`fabricated`) owns an on-disk **event inbox** and routes
events onto **lanes**, one per scarce resource; each stage runs in an
**out-of-process worker**, so a slow coder or reviewer holds only its own
lane. The stages are planner, plan writer, grill, coder, gate, merge and
Plant Manager. An **outside watchdog** (a separate binary, run by whatever
health check you already have) finds stuck work, because the core has no
timers. The MCP server, the CLI and the desktop app are all clients of the
same daemon.

| Piece | Where |
|---|---|
| core | [crates/fabricate-core](crates/fabricate-core) |
| daemon / CLI | [crates/fabricate-daemon](crates/fabricate-daemon) |
| watchdog | [crates/fabricate-watchdog](crates/fabricate-watchdog) |
| desktop app | [apps/desktop](apps/desktop) |
| docs | [docs/](docs/) |
| examples | [examples/](examples/) |
| recipes | [recipes/](recipes/) |
| packaging | [packaging/](packaging/) |

The full plan is in [docs/PLAN.md](docs/PLAN.md).

## Quickstart

About five minutes to be up and running — then you configure your model
and spec your project.

### Step 1 — Up and running (~5 minutes)

About five minutes from a fresh clone to watching a full ticket move
through spec lint, plan grill, coder, gates, merge and Plant Manager
review — locally. The factory is real: the dispatcher, the lanes, the
workers, the lint, the grill, the gate and the review packet. The coder,
the reviewer and `gh` are scripted stand-ins, so no model, API key or
GitHub account is needed.

```sh
git clone https://github.com/tomtom87/fabricate.git
cd fabricate
cargo build --release -p fabricate-daemon
scripts/quickstart.sh
```

You can also explore the factory in the desktop app — build instructions
under [Desktop](#desktop). The full walkthrough is in
[docs/quickstart.md](docs/quickstart.md). `fabricated run` runs the daemon;
`fabricated work <lane>` runs a lane worker.

### Step 2 — Next: configure your model and spec your project

Step 1 only proves the wiring. To run the factory on your own code:

- **Configure your model / worker CLIs** in `fabricate.toml`. `[coder] command`
  is any coder CLI that reads the brief on stdin and edits the ticket's
  worktree — Qwen Code is the documented example
  ([docs/qwen-coder.md](docs/qwen-coder.md), [docs/coder.md](docs/coder.md)).
  `[grill] reviewer` is the fresh plan reviewer
  ([docs/specs.md](docs/specs.md)). `[planner] command` and the plan writer
  are any programs too ([docs/planner.md](docs/planner.md)). A model can be
  local or remote, as long as the CLI you point at can drive it — Fabricate
  binds to no vendor, and no model is bundled. The Plant Manager briefing
  can be handed to your own review CLI (Claude, Grok Build, Codex or
  Gemini) interactively ([docs/plant-manager.md](docs/plant-manager.md)).
  Start from [examples/single-host/fabricate.toml](examples/single-host/fabricate.toml);
  `fabricated wizard` profiles the machine and suggests a setup
  ([docs/wizard.md](docs/wizard.md)). Point `[repo] checkout` at your
  project's local clone.
- **Spec your project.** Write a small first spec at `specs/<name>.md` in
  your repo, following the format in [docs/specs.md](docs/specs.md) — one
  behaviour, at most 2 non-test code files, one failing-first `Acceptance:`
  test. Check it with `fabricated lint specs/<name>.md`, then open a ticket
  with `fabricated open <ticket>`. For a real forge, see "Make it yours" in
  [docs/quickstart.md](docs/quickstart.md): pointing at a real GitHub repo
  opens real pull requests, so try a scratch repository first.

### Desktop app

```sh
cd apps/desktop/src-tauri && cargo build --release
./target/release/fabricate-desktop
```

The binary is `fabricate-desktop`; run it from `apps/desktop/src-tauri`. On
Linux the build needs the WebKit/GTK development packages — see
[Building and testing](docs/gui.md#building-and-testing) in
[docs/gui.md](docs/gui.md).

### Install

v0.3.1 is published for Linux (x86_64 and ARM64) and Windows (x86_64 and
ARM64) at the [release page](https://github.com/tomtom87/fabricate/releases/tag/v0.3.1).

- **Linux x86_64 release tarball** —
  [fabricate-0.3.1-x86_64-unknown-linux-gnu.tar.gz](https://github.com/tomtom87/fabricate/releases/download/v0.3.1/fabricate-0.3.1-x86_64-unknown-linux-gnu.tar.gz)
  (contains `fabricated`, `fabricate-watchdog`, `LICENSE`, `README.md`);
  verify it with `sha256sum -c fabricate-0.3.1-x86_64-unknown-linux-gnu.tar.gz.sha256`.
  A Linux ARM64 tarball (`fabricate-0.3.1-aarch64-unknown-linux-gnu.tar.gz`)
  is on the release page too.
- **Windows release archives** —
  `fabricate-0.3.1-x86_64-pc-windows-gnu.zip` and
  `fabricate-0.3.1-aarch64-pc-windows-gnullvm.zip` (each contains
  `fabricated.exe`, `fabricate-watchdog.exe`, `LICENSE`, `README.md`),
  each with a `.sha256` sidecar file to verify against.
- **Linux install script** (checksum-verified) — from a clone:

  ```sh
  sh packaging/install.sh --version 0.3.1
  ```

  installs `fabricated` and `fabricate-watchdog` into `~/.local/bin`. See
  [packaging/install.sh](packaging/install.sh) and
  [docs/packaging.md](docs/packaging.md).
- **From source** (any supported OS, and how the desktop app is built):

  ```sh
  git clone https://github.com/tomtom87/fabricate.git
  cd fabricate
  cargo build --release --workspace --locked
  ```

  The binaries land in `target/release/` (`fabricated`, `fabricate-watchdog`).
- **Not in v0.1.0 yet:** desktop bundles (`.deb`, `.rpm`, `.AppImage` can be
  built locally with `cargo tauri build`), a Homebrew tap (the formula
  template is in the repo,
  [packaging/homebrew/fabricate.rb.tmpl](packaging/homebrew/fabricate.rb.tmpl)),
  and `cargo binstall` (untested).

Rust 1.89 or newer is required ([rust-toolchain.toml](rust-toolchain.toml)).

## Desktop

The desktop app is a Tauri v2 shell over the Rust core — zero business logic
is duplicated in the desktop layer, and zero timers. It shows the Factory
Floor, Review & Gates, Code Graph, Config & Plugins and the Wizard, and can
connect to a daemon on another machine (Bearer, Basic or no auth, with a Test
connection button).

Building, running and the current limitations are in
[Building and testing](docs/gui.md#building-and-testing) in
[docs/gui.md](docs/gui.md).

## Roadmap

[Fabricate v0.3.1](https://github.com/tomtom87/fabricate/releases/tag/v0.3.1)
is the latest release. See [CHANGELOG.md](CHANGELOG.md) for release history.
Linux x86_64 is the verified platform.

| Shipped in v0.1 | Since v0.1, and still open |
|---|---|
| Daemon core and event lanes | Shipped: CI watcher and merge train |
| Specs, plans and grill | Shipped: /land QA, repo onboarding, and the live push stream and control plane (v0.3) |
| Coder hooks | Started: factory telemetry (health and metrics endpoints); opt-in local telemetry metrics remain open |
| Gates | Open: macOS and Windows desktop packaging |
| Merge and pull requests | |
| Plant Manager review | |
| Outside watchdog | |
| Hardware wizard | |
| Desktop app (Factory Floor, Review & Gates, Code Graph, Config & Plugins, Wizard) | |
| Remote daemon connections | |
| MCP server | |
| Recipes | |
| Packaging scripts | |

The full product plan and roadmap are in [docs/PLAN.md](docs/PLAN.md); what is
proven, and what is not, is in [docs/proven.md](docs/proven.md).

## Docs

The full documentation is published at
[Read the Docs](https://fabricate.readthedocs.io/en/latest/) and is also in
[docs/](docs/index.md). Start with
[What is proven, and what is not](docs/proven.md).

| Page | What it covers |
|---|---|
| [docs/index.md](docs/index.md) | Overview and where to start |
| [docs/quickstart.md](docs/quickstart.md) | A fresh clone to a ticket with a review packet, about five minutes, no GitHub account or model needed |
| [docs/gui.md](docs/gui.md) | The desktop app: Factory Floor, Review & Gates, Code Graph, Config & Plugins, Wizard, remote daemon connections, and building |
| [docs/wizard.md](docs/wizard.md) | Profile the machine, detect the LAN, probe the network |
| [docs/specs.md](docs/specs.md) | The spec format and its limits |
| [docs/gates.md](docs/gates.md) | The gate stage: checks, holds, and resolution |
| [docs/plant-manager.md](docs/plant-manager.md) | Review packets, briefings, and decisions |
| [docs/coder.md](docs/coder.md) | The coder contract and the hooks |
| [docs/merge.md](docs/merge.md) | The merge stage and the forge adapter |
| [docs/mcp.md](docs/mcp.md) | The MCP server: tools and resources |
| [docs/watchdog.md](docs/watchdog.md) | The outside watchdog |
| [docs/recipes.md](docs/recipes.md) | Machine-verifiable recipes |
| [docs/readiness.md](docs/readiness.md) | The repo readiness gate |
| [docs/packaging.md](docs/packaging.md) | Install script, release tarball, desktop bundles, Homebrew template |
| [docs/proven.md](docs/proven.md) | What is proven, and what is not |
| [docs/PLAN.md](docs/PLAN.md) | The full product plan: what v0.1.0 shipped and the post-v0.1 roadmap |
| [docs/RULES.md](docs/RULES.md) | The factory defaults |

## Contributing & Licence

See [CONTRIBUTING.md](CONTRIBUTING.md) and the factory defaults in
[docs/RULES.md](docs/RULES.md).

MIT. See [LICENSE](LICENSE). Copyright (c) 2026 Tom Whitbread.

Third-party notices: [docs/THIRD-PARTY.md](docs/THIRD-PARTY.md). Tools
Fabricate may invoke, such as
[git-coworktree](https://github.com/dwisiswant0/git-coworktree) (Apache-2.0),
are invoked when present but not shipped here, and keep their own licences.
