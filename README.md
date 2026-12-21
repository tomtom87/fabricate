# Fabricate

<!-- logo: docs/assets/logo.svg (coming soon; uncomment when the logo lands)
<p align="center"><img src="docs/assets/logo.svg" alt="Fabricate logo" width="160"></p>
-->

Software fabrication — your manufacturing plant for software.

## Pitch

Fabricate is a self-hosted, autonomous, event-driven, local-first software
factory, written in Rust, with a CLI and headless daemon (`fabricated`), an
MCP server, and a Tauri v2 desktop app. Work moves on events: zero timers,
zero polling, zero hidden agent loops in the core.

The factory bakes in engineering habits learned building a production
pipeline (Thicket): event-driven work, small specs, plans grilled by a fresh
reviewer before coding, git worktrees, test-first hooks, and a flow test as
the definition of done. Frontier tools you already subscribe to — Claude, Grok
Build, Codex, Gemini — slot in as an interactive **Plant Manager** review and
check-in layer, through each tool's official CLI. There are no forced
headless API-billing loops.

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

## Install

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
  Desktop app: see [Building and testing](docs/gui.md#building-and-testing) in
  [docs/gui.md](docs/gui.md). Needs Rust 1.89 or newer
  ([rust-toolchain.toml](rust-toolchain.toml)).
- **Linux install script** [packaging/install.sh](packaging/install.sh) — checksum-verified; `--from-archive` for a local tarball — [docs/packaging.md](docs/packaging.md)
- **Release tarball** [packaging/build-release-tarball.sh](packaging/build-release-tarball.sh) — [docs/packaging.md](docs/packaging.md)
- **Linux desktop bundles** `.deb`, `.rpm`, `.AppImage` via `cargo tauri build` — [docs/packaging.md](docs/packaging.md)
- **Homebrew** formula template [packaging/homebrew/fabricate.rb.tmpl](packaging/homebrew/fabricate.rb.tmpl) (no tap yet)
- **`cargo binstall fabricate-daemon`** — the binstall metadata is present in [crates/fabricate-daemon/Cargo.toml](crates/fabricate-daemon/Cargo.toml); it needs a release to install from

## Quickstart (about 5 minutes)

```sh
git clone https://github.com/tomtom87/fabricate.git
cd fabricate
cargo build --release -p fabricate-daemon
scripts/quickstart.sh
```

It carries a ticket through spec lint, the grill, the coder, the gate and the
merge stage to a review packet, using scripted stand-ins — no GitHub account
or model needed. The full walkthrough is in
[docs/quickstart.md](docs/quickstart.md).

## Architecture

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

## Documentation

Full documentation lives in [docs/](docs/index.md) and is set up to publish on
Read the Docs (MkDocs). Start with
[What is proven, and what is not](docs/proven.md).

## Project status

Fabricate is a pre-release v0.1 candidate. Linux x86_64 is the verified
platform, and the repository is private until the owner decides to publish
it. Milestone detail is in [docs/PLAN.md](docs/PLAN.md) and
[docs/proven.md](docs/proven.md).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and the factory defaults in
[docs/RULES.md](docs/RULES.md).

## Licence

MIT. See [LICENSE](LICENSE). Copyright (c) 2026 Tom Whitbread.

Third-party notices: [docs/THIRD-PARTY.md](docs/THIRD-PARTY.md). Tools
Fabricate may invoke, such as
[git-coworktree](https://github.com/dwisiswant0/git-coworktree) (Apache-2.0),
are invoked when present but not shipped here, and keep their own licences.
