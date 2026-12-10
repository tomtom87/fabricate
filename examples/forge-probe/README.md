# Forge probe

The setup used on 2026-12-03 to run Fabricate's merge stage against the real
`gh` and a real GitHub repository (see [docs/forge-probe.md](../../docs/forge-probe.md)).
It **opens a real pull request**. Do not run it unless you mean to.

1. Clone the target repository to `checkout/` beside `fabricate.toml`; copy
   `project/specs` and `project/plans` into it (uncommitted); set `[repo]
   owner` and `name` in `fabricate.toml`.
2. `fabricated open forge-probe`, `drain`, then
   `emit plan.approved --payload '{"plan":"plans/forge-probe.md","spec":"specs/forge-probe.md"}'`,
   `drain`, `work coder --drain`, `drain`, `work merge --drain`.
3. `tools/gh-record` runs the real `gh` and writes each call's arguments,
   exit status, stdout and stderr to `tools/gh-calls.log` (not the
   environment, so no token).
4. Clean up: `gh pr close <n> --repo OWNER/NAME`, then
   `git push origin --delete fabricate/forge-probe` (never force).

The `[merge] token` path (a `[secrets.*]` file reference, a sentinel
`GH_TOKEN` in the process environment so inheritance cannot explain a
success) is described in the same document; do not put a token in this
directory or in the config you commit.
