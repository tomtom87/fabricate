# Recipes

Community recipes for running Fabricate on real hardware and real repos.

A recipe is **machine-verifiable**. It is not a blog post. Each recipe must
include:

- Pinned versions of Fabricate, git, and any models or CLIs it depends on.
- The hardware tier it targets (for example a single-GPU homelab, or a
  multi-slot or cloud host).
- A benchmark and canary report produced by the wizard and the flow check,
  not a handwritten claim.

This directory is a placeholder until the wizard and flow check exist. Do
not add unverifiable write-ups here.

Shared benchmarks will live alongside recipes once the harness can produce
them. Optional anonymous telemetry (opt-out; a working heartbeat and
anonymous performance stats only; never code or repo details) is described
in [docs/PLAN.md](../docs/PLAN.md) and is not collected yet.
