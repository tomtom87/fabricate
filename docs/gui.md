# Desktop GUI

Fabricate's desktop app is a **Tauri v2** shell over the existing Rust core
(`fabricate-core`). Zero business logic is duplicated in the desktop layer.

## Screenshots

![Factory Floor of the Fabricate desktop app: the quickstart factory with its attention banner, ticket counts, coverage and pipeline lanes](assets/screen-factory-floor.png)

*Factory Floor: the attention banner, ticket counts, coverage and the pipeline lanes of the selected factory.*

![Review & Gates: ticket T-1 is selected and its Plant Manager briefing is shown with Approve, Revise and Respec buttons](assets/screen-review-gates.png)

*Review & Gates: a ticket waiting for the Plant Manager decision, with its briefing and the Approve / Revise / Respec actions.*

![Code Graph: crates and packages view of the Fabricate repository showing fabricate-daemon, fabricate-watchdog and fabricate-core](assets/screen-code-graph.png)

*Code Graph: the crates and packages of the selected repository as a layered dependency graph.*

![Config & Plugins: the structured configuration form grouped into Factory, Repo, Paths and Workers sections](assets/screen-config.png)

*Config & Plugins: the structured configuration form, grouped by section.*

## Architecture

1. **Headless command layer (`crates/fabricate-core/src/gui_api.rs`):**
   Every GUI command is a thin wrapper around existing core helpers
   (`projects`, `project_view`, `code_graph`, `config_view`, `config_edit`,
   `plugins`, `pm`, `gate`) using shared helpers (`mcp::load_project_config`,
   `Config::source_file`, `code_graph::graph_at_level`, `pm::briefing`,
   `pm::decide_record`, `gate::resolve_record`). Because it has no GTK/WebKit
   dependency, it is fully unit/integration-tested in the headless root
   workspace (`cargo test --workspace --locked`).
2. **Tauri v2 shell (`apps/desktop/src-tauri/`):**
   Standalone crate (`fabricate-desktop`, excluded from the root workspace so
   headless servers without WebKit/GTK headers stay green). Resolves the
   project registry path once at startup (`projects::registry_path_from_env()`)
   and exposes 21 `#[tauri::command]` handlers that forward one-for-one to
   `fabricate_core::gui_api`:
   - `gui_registry_path`
   - `gui_list_projects`, `gui_add_project`, `gui_remove_project`, `gui_use_project`
   - `gui_project_status`
   - `gui_code_graph`
   - `gui_get_config`, `gui_set_config`
   - `gui_list_plugins`, `gui_set_plugin_enabled`
   - `gui_pm_brief`, `gui_pm_decide`
   - `gui_gate_resolve`
   - `gui_probe_hardware`, `gui_wizard_check`, `gui_onboard_repo` (s46)
   - `gui_list_tickets`, `gui_get_ticket`, `gui_open_ticket`, `gui_add_plugin` (s47)
3. **Dependency-free UI (`apps/desktop/ui/`):**
   Plain HTML, CSS (light & dark themes switched by `data-theme` on `<html>`, dark by default), and ES modules
   (`index.html`, `styles.css`, `app.js`, `lib.js`) with zero npm packages,
   zero bundlers, zero network requests (GitHub links are plain anchors the user clicks), and **zero timers** (refreshes on user
   action and after every mutating command, per [RULES.md](RULES.md) §1).

## Views

- **Portfolio (sidebar):** live project list with status badges (`healthy`,
  `needs you`, `unavailable`), active project switcher, add/remove project
  controls, and resolved registry path.
- **Factory Floor:** factory header, human-readable attention banner,
  coverage bar (percent vs minimum), ticket counts, pipeline lanes
  (`ticket`, `spec`, `plan`, `code`, `pr`, `gate`, `pm`, `other`) with ETAs,
  overdue badges, failing checks, and the read-only **Merge train**
  section: the selected project's merge-train queue in queue order
  (position, ticket, pull request, `head`/`queued` state) and the last
  deploy line (ok, or failed with the exit code and timeout — built from
  the record's safe fields, never its output), from the `merge_train`
  section of `gui_project_status`.
- **Review & Gates:** queue of tickets awaiting Plant Manager review or held
  at a gate; briefing viewer with shareable redaction toggle; Approve / Revise
  / Respec and Pass / Fail actions with notes. Read-only CI results: each
  queue row shows a CI badge and the detail shows the selected ticket's CI
  line under the heading, both from the `ci` section of `gui_project_status`
  (one entry per open ticket with a CI result) — `CI passed`, `CI pending`,
  `CI failed` or `CI timed out`, with the missing, failing and timed-out
  check names and the refusal reason when any; a ticket without a result
  shows *No CI result recorded.*
- **Code Graph:** interactive SVG layered dependency graph with Crates &
  packages / Modules toggle and language badges across Rust, Python,
  JavaScript/TypeScript, and Go.
- **Config & Plugins:** sorted configuration table, config editor with
  dry-run diff preview before apply, and plugin enable/disable toggles.
- **Wizard (s46):** three numbered steps.
  1. *Hardware probe* calls gui_probe_hardware, which measures the machine in
     a scratch temp dir (nothing is written to any project) and returns
     hardware, tier, machine profile (git version, filesystem, backend), the
     git/gh/cargo/node/python3 tool lookup, and a one-line summary.
  2. *Onboard a repo* calls gui_onboard_repo with a project name, a local git
     repo path and an optional state root. *Preview (dry run)* writes nothing;
     *Onboard* writes a minimal fabricate.toml when the repo has none (an
     existing one is validated and never overwritten) and registers the
     project. A failed registration rolls the created config back.
  3. *Readiness check* calls gui_wizard_check for the active project and shows
     an overall pass/warn/fail verdict plus eight checks (configuration, git
     repository, git tool, state root, inbox, hardware wizard report, repo
     readiness, autonomy), each with a detail and hint. The check is
     read-only.

  The tab also has a network probe (targets, optional detected LAN subnets)
  that checks which hosts answer.

## Building and testing

On Linux, Tauri v2 requires system WebKit/GTK development packages
(`pkg-config`, `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`,
`libayatana-appindicator3-dev`, `librsvg2-dev`, `libsoup-3.0-dev`,
`libjavascriptcoregtk-4.1-dev`).

```bash
# Build the desktop binary
cd apps/desktop/src-tauri && cargo build --release

# Run the desktop crate's unit tests
cd apps/desktop/src-tauri && cargo test --release

# Run the headless gui_api tests (root workspace)
cargo test -p fabricate-core --test gui_api --test plant_manager --locked

# Run the UI pure-helper tests (Node 24+)
node --test apps/desktop/ui/tests/lib.test.mjs
```

## Current limitations

- Built and verified on Linux (x86_64) against a local project registry;
  macOS and Windows bundles (`bundle.active = false`) are not packaged yet.
  Remote daemon connections arrived in s48 (see below); the GUI switcher and
  the built-in client talk plain `http://`, so reach remote hosts over
  Tailscale, an SSH tunnel or a reverse proxy.

## s47: GUI polish and CLI parity

- **Dark mode (default):** the app starts in dark mode. The *Light*/*Dark* toggle in the tab bar switches themes and remembers the choice in `localStorage` (`fabricate.theme`); storage access is guarded so headless tests and locked-down webviews fall back to dark.
- **One reusable modal:** every user-input flow goes through a single accessible dialog (`modalModel` / `validateModal` in `lib.js`, one overlay in `index.html`, one controller in `app.js`). It renders typed fields (text, path, select, checkbox, textarea), validates required fields, shows errors inside the dialog, and closes on Cancel, backdrop click or Escape. It is used by *Add project…* (sidebar), *Open ticket…* (Factory Floor header, `gui_open_ticket`) and *Add plugin…* (Plugins section, `gui_add_plugin`).
- **GitHub links:** the Factory Floor and Review & Gates headers link the repository; ticket ids on floor cards and in the review list/detail link to the GitHub issue; floor cards show a *PR #n* link when a pull request exists. Links open in a new tab (`target="_blank" rel="noopener noreferrer"`). The data comes from `gui_project_status` (`repo_url`) and ticket summaries (`issue_number`, `github_url`).
- **Structured Config form:** the Config & Plugins tab shows a form grouped by section, built from `gui_get_config`'s new `fields` metadata (`key`, `section`, `label`, `type`: string/number/boolean/enum/secret_ref, `value`, `editable`, `options`). Booleans are checkboxes, enums are selects, secret references are read-only badges. *Dry-run preview* runs `gui_set_config` with `dryRun` for each changed field and shows the diffs; *Save* writes them. Both are disabled until something changes.
- **CLI parity for agents:** `fabricated --config fabricate.toml tickets` prints every tracked ticket (the same JSON as the MCP `list_tickets` tool, `ticket_view::list`) and `fabricated --config fabricate.toml ticket <id>` prints one ticket in full (same as MCP `get_ticket`, `ticket_view::detail`). Both are read-only and take no lock.
- Headless additions in `gui_api`: `list_tickets`, `get_ticket`, `open_ticket` (emits `ticket.opened`, refuses an empty name) and `add_plugin` (dry-run supported); `get_config` adds `fields` from `config_edit::config_form_fields`.

## s48: Remote host switcher and two s47 fixes

- **Host bar:** the tab bar has a compact daemon selector (*Local* plus the saved remotes), a status pill (*Local*, *Remote*, *Connected v…*, *Unreachable*, *Token unset*), a *Test* button that pings the active remote (`gui_test_remote`), and *+ Remote*, which opens the shared modal with *name*, *url* and *token env var* (`gui_add_remote`).
- **Routing:** while a remote is active, `app.js` sends every `gui_*` invoke through `gui_remote_call` (`remote`, `method`, `params`), except the local-only commands (remote management, `gui_open_external_url`, `gui_registry_path`). If the remote cannot be reached, the pill turns *Unreachable* and the error banner shows the message. Pure helpers in `lib.js`: `remoteHostModel`, `routeCommand`, `addRemoteModal`.
- **Tauri commands:** `gui_list_remotes`, `gui_add_remote`, `gui_remove_remote`, `gui_test_remote`, `gui_remote_call`, and `gui_open_external_url`. The last one only accepts `https://github.com/...` URLs (no other scheme or host, no whitespace, control characters or backslashes) and opens them with `xdg-open` (Linux), `open` (macOS) or `cmd /C start` (Windows).
- **s47 fix 1:** unsaved Config form edits are cleared when the user switches projects, removes the active project, or switches hosts (`resetProjectScopedState`).
- **s47 fix 2:** GitHub links carry the `github-link` class. Inside Tauri a click is handed to `gui_open_external_url`, so the link opens in the system browser; outside Tauri the normal anchor behaviour stays.
