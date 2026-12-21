# Fabricate

<div align="center">

<img src="docs/assets/fabricate-logo.png" alt="Fabricate logo: a pixel-art 10-Sefirot tree beside the 8-bit FABRICATE wordmark" width="560">

**Fabricate is an open-source, local-first software factory — a headless daemon and a desktop app — that turns tickets into reviewed pull requests through explicit gates.**

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.89%20or%20newer-orange.svg)](https://www.rust-lang.org)
[![Status](https://img.shields.io/badge/status-v0.1%20(pre-release)-yellow.svg)](docs/proven.md)
[![Docs](https://img.shields.io/badge/docs-read%20the%20docs-blue.svg)](docs/index.md)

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

About five minutes from a fresh clone to a ticket that has gone through spec
lint, the grill, the coder, the gate and the merge stage, with a review packet
waiting for you. It uses scripted stand-ins — no GitHub account or model
needed.

```sh
git clone https://github.com/tomtom87/fabricate.git
cd fabricate
cargo build --release -p fabricate-daemon
scripts/quickstart.sh
```

The full walkthrough is in [docs/quickstart.md](docs/quickstart.md).
`fabricated run` runs the daemon; `fabricated work <lane>` runs a lane worker.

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

No release has been published yet — the repository is private and nothing is
tagged — so today the working path is building from source. The other options
below exist in the repo and are ready for when a release is cut:

- **From source**

  ```sh
  git clone https://github.com/tomtom87/fabricate.git
  cd fabricate
  cargo build --release --workspace --locked
  ```

  The binaries land in `target/release/` (`fabricated`, `fabricate-watchdog`).
- **Linux install script** [packaging/install.sh](packaging/install.sh) — checksum-verified; `--from-archive` for a local tarball — [docs/packaging.md](docs/packaging.md)
- **Release tarball** [packaging/build-release-tarball.sh](packaging/build-release-tarball.sh) — [docs/packaging.md](docs/packaging.md)
- **Linux desktop bundles** `.deb`, `.rpm`, `.AppImage` via `cargo tauri build` — [docs/packaging.md](docs/packaging.md)
- **Homebrew** formula template [packaging/homebrew/fabricate.rb.tmpl](packaging/homebrew/fabricate.rb.tmpl) (no tap yet)
- **`cargo binstall fabricate-daemon`** — the binstall metadata is present in [crates/fabricate-daemon/Cargo.toml](crates/fabricate-daemon/Cargo.toml); it needs a release to install from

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

Fabricate is a pre-release v0.1 candidate. Linux x86_64 is the verified
platform, and the repository is private until the owner decides to publish
it.

| Shipped in v0.1 | Planned for v0.2 |
|---|---|
| Daemon core and event lanes | CI / merge-train / deploy module |
| Specs, plans and grill | macOS and Windows desktop packaging |
| Coder hooks | Telemetry (not started) |
| Gates | |
| Merge and pull requests | |
| Plant Manager review | |
| Outside watchdog | |
| Hardware wizard | |
| Desktop app (Factory Floor, Review & Gates, Code Graph, Config & Plugins, Wizard) | |
| Remote daemon connections | |
| MCP server | |
| Recipes | |
| Packaging scripts | |

Milestone detail is in [docs/PLAN.md](docs/PLAN.md); what is proven, and what
is not, is in [docs/proven.md](docs/proven.md).

## Docs

Full documentation lives in [docs/](docs/index.md) and is set up to publish on
Read the Docs (MkDocs). Start with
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
| [docs/PLAN.md](docs/PLAN.md) | The full product plan and milestone status |
| [docs/RULES.md](docs/RULES.md) | The factory defaults |

## Contributing & Licence

See [CONTRIBUTING.md](CONTRIBUTING.md) and the factory defaults in
[docs/RULES.md](docs/RULES.md).

MIT. See [LICENSE](LICENSE). Copyright (c) 2026 Tom Whitbread.

Third-party notices: [docs/THIRD-PARTY.md](docs/THIRD-PARTY.md). Tools
Fabricate may invoke, such as
[git-coworktree](https://github.com/dwisiswant0/git-coworktree) (Apache-2.0),
are invoked when present but not shipped here, and keep their own licences.
