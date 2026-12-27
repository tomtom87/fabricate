# Changelog

Releases are listed newest first.

## v0.3.0 — 2026-12-28

Fabricate v0.3.0 ships `/land` with an asynchronous QA department, the impact
and dependency/security QA jobs, and `fabricated onboard` for repo onboarding.

- **/land and async QA pipeline (L1–L8)**
  - L1 #79 (PR #80): QA request record, validation, atomic write to `state/qa/<id>.json`, `land.requested` / `qa.requested` events.
  - L2 #81 (PR #82, review fix `ec96f80`): additive `[qa]`, `[[qa.checks]]`, `[[deploy.targets]]`, `[[qa.reporters]]` config schema and validation.
  - L3 #84 (PR #85): `fabricated land` and `fabricated qa status` CLI, MCP `land_submit` / `land_status`.
  - L4 #87 (PR #88): HTTP intake, `POST /api/v1/call` methods `land.submit` and `land.status`.
  - L5a #89 (PR #90): `stage = qa` stage wiring, announces `land.queued`.
  - L5b #91 (PR #92): resource-aware QA scheduler inside the qa stage.
  - L6 #93 (PR #94): CI auto-detect proposes `[[qa.checks]]` without overwriting existing checks.
  - L7 #95 (PR #96): local CI runner in the qa stage, scratch worktree, scrubbed excerpts, `qa.finished`.
  - L8 #97 (PR #98): /land merge integration; `land.passed` counts as the CI pass for the merge train and never bypasses `pm.approved`.
- **L9 impact job** #106 (PR #107): blast radius of changed files from the module graph; direct dependants without tests flagged.
- **L10 dependency & security job** #108 (PR #109): runs `[qa] deps_cmd`, parses findings into the result; a missing tool is recorded as skipped, not failed.
- **Repo onboarding `fabricated onboard` (L18a–L18c)**
  - L18a #100 (PR #101): deterministic stack and existing-CI scan, path-scoped monorepo checks, profile recommendation (`qa-only`, `gradual`, `full-factory`).
  - L18b #102 (PR #103): live dry-run probe in a scratch worktree and Day-0 `baseline.json` separating verified checks from missing-environment ones.
  - L18c #104 (PR #105): `fabricated onboard [<path>] [--pr] [--branch <name>]`, Onboarding Report files and the Onboarding PR.
- **Other**: #76 (PR #78) deterministic, commit-bound HTML assurance receipt beside the Plant Manager packet; PR #86 README and docs hero copy; PR #99 plan note on per-lane cycle time and grill-rejection rate for 1F observability.

Later v0.3 slices (L11–L17 and pillars 2–5) are not in this release.

## Earlier releases

- v0.1.3 — 2026-12-25 — multi-platform release: Linux x86_64/ARM64 and Windows x86_64/ARM64 CLI archives, Linux desktop bundles. https://github.com/tomtom87/fabricate/releases/tag/v0.1.3
- v0.1.2 — 2026-12-23 — merge-train slices and a lock fix. https://github.com/tomtom87/fabricate/releases/tag/v0.1.2
- v0.1.1 — 2026-12-22 — dogfood bug fixes and the first CI module slices. https://github.com/tomtom87/fabricate/releases/tag/v0.1.1
- v0.1.0 — 2026-12-21 — first public release. https://github.com/tomtom87/fabricate/releases/tag/v0.1.0
