# Desktop GUI (M2 / s45)

Fabricate's desktop app is a **Tauri v2** shell over the existing Rust core
(`fabricate-core`). Zero business logic is duplicated in the desktop layer.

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
   and exposes 17 `#[tauri::command]` handlers that forward one-for-one to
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
3. **Dependency-free UI (`apps/desktop/ui/`):**
   Plain HTML, CSS (light & dark via `prefers-color-scheme`), and ES modules
   (`index.html`, `styles.css`, `app.js`, `lib.js`) with zero npm packages,
   zero bundlers, zero network URLs, and **zero timers** (refreshes on user
   action and after every mutating command, per [RULES.md](RULES.md) §1).

## Views

- **Portfolio (sidebar):** live project list with status badges (`healthy`,
  `needs you`, `unavailable`), active project switcher, add/remove project
  controls, and resolved registry path.
- **Factory Floor:** factory header, human-readable attention banner,
  coverage bar (percent vs minimum), ticket counts, pipeline lanes
  (`ticket`, `spec`, `plan`, `code`, `pr`, `gate`, `pm`, `other`) with ETAs,
  overdue badges, and failing checks.
- **Review & Gates:** queue of tickets awaiting Plant Manager review or held
  at a gate; briefing viewer with shareable redaction toggle; Approve / Revise
  / Respec and Pass / Fail actions with notes.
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
  macOS and Windows bundles (`bundle.active = false`) are not packaged yet;
  remote daemon connections are not built yet.
