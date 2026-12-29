# Changelog

Releases are listed newest first.

## v0.3.1 — 2026-12-29

Fabricate v0.3.1 ships the remaining /land QA jobs — fuzz, testgen, eval,
headless browser, drop-in QA, baseline/flake tracking, staging & reporting,
and the Grinder — the Expo/EAS and legacy/custom-stack onboarding, and the
Pillar 2 live push stream and multiplexed control plane.

- **/land and QA jobs (L6b, L6c, L11–L17)**
  - L6b #133 (PR #134, `133ae79`): Expo/EAS auto-detect proposes `expo-doctor` and an eas target for Expo/EAS repos.
  - L6c #135 (PR #136, `c4567c8`, docs `58bf369`): legacy & custom-stack onboarding — JUnit/TAP ingestion and the Jenkins adapter; TAP failure file/line read from the YAML diagnostic block.
  - L11 #111 (PR #112, `c574f52`): fuzz / property job, runs `[qa] fuzz_cmd` bounded by `fuzz_runs`, saves the crash input and a repro test artifact.
  - L12a #113 (PR #114, `2e7a574`, review fix `cab591d`): test-writing job, runs `[qa] testgen` for the changed files and stores proposed tests as uncommitted artifacts; `[qa] testgen` config key and a `testgen failed` skip reason.
  - L12b #115 (PR #116, `28b2a97`): eval job, scores the grill-style eval set through `calibration::score` and records the calibration score.
  - L12c #117 (PR #118, `34d8668`): headless browser job, runs `[[qa.browser]]` suites headless and records viewport visual diffs against the baseline.
  - L13a #119 (PR #120, `6c726b1`): drop-in QA library and per-slot env isolation.
  - L13b #121 (PR #122, `fb8475e`): `fabricated qa init` CLI writes the qa-only config from `qa::init_config`.
  - L14 #123 (PR #124, `4e74546`): baseline and flake tracker with agent-native failure packets.
  - L15 #125 (PR #126, `91342a4`): staging and deployment destinations with live verify and rollback hook.
  - L16a #127 (PR #128, `69c402b`): pluggable reporting, email, webhooks and feed builders.
  - L16b #129 (PR #130, `5082c1b`): HTTP feeds `GET /api/v1/feed.atom` and `GET /api/v1/notifications`.
  - L17 #131 (PR #132, `ba5bdcb`, tests `fed747a`): Fabricate's Grinder — coverage + call-tree/DRY hotspots, bench vs main baseline, defensive security audit.
- **Pillar 2 — live push stream & multiplexed control (1A–1F)**
  - 1A #137 (PR #138, `2b39390`): SSE event stream with a pure-Rust broadcaster and daemon notify bridge.
  - 1B #139 (PR #140, `7d22f9a`): wires the Tauri desktop UI to live SSE updates.
  - 1B #141 (PR #142, `4ad2d84`): Tauri SSE bridge commands for live desktop updates.
  - 1C #143 (PR #144, `49add06`): multiplexed `--all-projects` MCP routing across registered projects.
  - 1D #145 (PR #146, `70a382b`): multiplexed control socket across registered projects.
  - 1E #147 (PR #148, `af4dc59`): remote API principals, roles, project scope and stealth hardening; named `[[remote.principals]]` with roles viewer, agent, operator, super-admin and per-project scope.
  - 1F #149 (PR #150, `14b83f0`, `b52ec0f`): serves `/healthz` and `/metrics` for systems and repo health, with JSONL telemetry logs.

Pillar 2 slice 1G and pillars 3–5 are not in this release; 1G is deferred to v0.3.2.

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
