# Fabricate documentation

![Fabricate logo: a pixel-art 10-Sefirot tree beside the 8-bit FABRICATE wordmark](assets/fabricate-logo.png)

**Bring any agent. Run one factory.**

The open-source toolkit that ties your agents, CI, and QA together across every stack and platform — desktop, mobile, or self-hosted, on your hardware or theirs.

*Unified. Consistent. Collaborative. Quantified. Fabricated.*

Fabricate handles fuzzing, scoping, benchmarking, ideation, reporting, and delegation in a departmentalized fashion — each discipline on its own lane, ready for the post-quantum era as convergence to singularity beckons.

![Fabricate desktop app walkthrough](assets/fabricate-demo.gif)

*The desktop app moving through the Factory Floor, Review & Gates, Code Graph, Config & Plugins, the Wizard, and the Add Remote Daemon dialog.*

Fabricate is a self-hosted, autonomous, event-driven, local-first software
factory, written in Rust. A headless daemon (`fabricated`) routes events onto
lanes and runs the stages — planner, plan writer, grill, coder, gate, merge
and Plant Manager — in out-of-process workers; a CLI, an MCP server and a
Tauri v2 desktop app are its clients. The core has zero timers and zero
polling.

## Start here

- [Quickstart](quickstart.md) — a fresh clone to a ticket with a review
  packet, about five minutes, no GitHub account or model needed.
- [Hardware wizard](wizard.md) — profile the machine, detect the LAN, probe
  the network.
- [Desktop GUI](gui.md) — the Factory Floor, review queue, code graph, config
  form and remote daemon connections.
- [MCP server](mcp.md) — let an agent CLI read and steer the factory.

## The shape of the project

- [Plan](PLAN.md) — the full product plan: what v0.1.0 shipped and the
  post-v0.1 roadmap.
- [What is proven, and what is not](proven.md) — per feature and flow, with
  the limits.
- [Packaging](packaging.md) — install script, release tarball, desktop
  bundles, Homebrew template.

## Everything else

The navigation on the left covers the rest: the core concepts (rules, specs,
planner, coder, gates, merge, Plant Manager, workers, watchdog, webhook), the
interfaces (GUI, MCP, control channel), verification (recipes, readiness,
metrics, release readiness, third-party licences) and the flow scenarios
F1–F20 with their stability evidence.
