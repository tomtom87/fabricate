# Recipes

Community recipes for running Fabricate on real hardware and real repos.

A recipe is **machine-verifiable**. It is not a blog post. Each recipe
includes:

- Pinned versions of Fabricate, git, and any models or CLIs it depends on.
  (Models are pinned by the hash of a file you already have; none is bundled.)
- The hardware tier it targets.
- A benchmark and canary it must pass, produced by the wizard and the flow
  check, not a handwritten claim.

Format, commands and the result report are in [docs/recipes.md](../docs/recipes.md).

```text
fabricated recipe check  recipes/baseline-cpu-only
fabricated recipe run    recipes/baseline-cpu-only --out result.json
fabricated recipe verify recipes/baseline-cpu-only result.json
```

| Recipe | Tier | Needs |
|---|---|---|
| [baseline-cpu-only](baseline-cpu-only/) | cpu-only (the floor: any machine passes) | Fabricate 0.0.x, git 2.20 or newer |

A recipe lives in `recipes/<name>/` with a `recipe.toml` and the files it
pins. A result report from a real machine can sit beside it in `results/`
(`fabricated recipe verify` accepts it for exactly that recipe file; to believe
the numbers, run the recipe yourself). Read a recipe before you run it:
`flow_commands` are arbitrary commands, and `recipe check` lists them.
Do not add write-ups that cannot be checked.

Optional anonymous telemetry is not part of this harness and is not collected;
see [docs/PLAN.md](../docs/PLAN.md).
