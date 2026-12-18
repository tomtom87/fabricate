//! The Fabricate desktop shell (s45c): a Tauri v2 window over the core.
//!
//! Every command forwards to `fabricate_core::gui_api` (one line each);
//! no business logic lives here. The project registry path is resolved
//! once at startup and held in Tauri state; when the lookup failed,
//! every command returns that error string. No timers.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use tauri::State;

/// The project registry path, resolved once in [`run`].
struct Registry(Result<PathBuf, String>);

/// The registry path, or the startup error cloned out of the state.
fn reg(state: &Registry) -> Result<&Path, String> {
    state
        .0
        .as_ref()
        .map(PathBuf::as_path)
        .map_err(|e| e.clone())
}

fn list_projects(registry: &Path) -> Result<Value, String> {
    fabricate_core::gui_api::list_projects(registry)
}

fn add_project(registry: &Path, name: &str, config: &Path) -> Result<Value, String> {
    fabricate_core::gui_api::add_project(registry, name, config)
}

fn remove_project(registry: &Path, name: &str) -> Result<Value, String> {
    fabricate_core::gui_api::remove_project(registry, name)
}

fn use_project(registry: &Path, name: &str) -> Result<Value, String> {
    fabricate_core::gui_api::use_project(registry, name)
}

fn project_status(registry: &Path, project: Option<&str>) -> Result<Value, String> {
    fabricate_core::gui_api::project_status(registry, project)
}

fn code_graph(registry: &Path, project: Option<&str>, level: &str) -> Result<Value, String> {
    fabricate_core::gui_api::code_graph(registry, project, level)
}

fn get_config(registry: &Path, project: Option<&str>) -> Result<Value, String> {
    fabricate_core::gui_api::get_config(registry, project)
}

fn set_config(
    registry: &Path,
    project: Option<&str>,
    key: &str,
    value: &Value,
    dry_run: bool,
) -> Result<Value, String> {
    fabricate_core::gui_api::set_config(registry, project, key, value, dry_run)
}

fn list_plugins(registry: &Path, project: Option<&str>) -> Result<Value, String> {
    fabricate_core::gui_api::list_plugins(registry, project)
}

fn set_plugin_enabled(
    registry: &Path,
    project: Option<&str>,
    name: &str,
    enabled: bool,
) -> Result<Value, String> {
    fabricate_core::gui_api::set_plugin_enabled(registry, project, name, enabled)
}

fn pm_brief(
    registry: &Path,
    project: Option<&str>,
    ticket: &str,
    shareable: bool,
) -> Result<Value, String> {
    fabricate_core::gui_api::pm_brief(registry, project, ticket, shareable)
}

fn pm_decide(
    registry: &Path,
    project: Option<&str>,
    ticket: &str,
    decision: &str,
    note: Option<&str>,
) -> Result<Value, String> {
    fabricate_core::gui_api::pm_decide(registry, project, ticket, decision, note)
}

fn gate_resolve(
    registry: &Path,
    project: Option<&str>,
    ticket: &str,
    outcome: &str,
    note: Option<&str>,
) -> Result<Value, String> {
    fabricate_core::gui_api::gate_resolve(registry, project, ticket, outcome, note)
}

fn probe_hardware() -> Result<Value, String> {
    fabricate_core::gui_api::probe_hardware()
}

fn wizard_check(registry: &Path, project: Option<&str>) -> Result<Value, String> {
    fabricate_core::gui_api::wizard_check(registry, project)
}

fn onboard_repo(
    registry: &Path,
    name: &str,
    repo_path: &Path,
    state_root: Option<&Path>,
    dry_run: bool,
) -> Result<Value, String> {
    fabricate_core::gui_api::onboard_repo(registry, name, repo_path, state_root, dry_run)
}

/// The resolved registry path, or the startup error.
#[tauri::command]
fn gui_registry_path(state: State<'_, Registry>) -> Result<Value, String> {
    reg(&state).map(|path| json!({ "path": path.to_string_lossy() }))
}

#[tauri::command]
fn gui_list_projects(state: State<'_, Registry>) -> Result<Value, String> {
    reg(&state).and_then(list_projects)
}

#[tauri::command]
fn gui_add_project(
    state: State<'_, Registry>,
    name: String,
    config: String,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| add_project(registry, &name, Path::new(&config)))
}

#[tauri::command]
fn gui_remove_project(state: State<'_, Registry>, name: String) -> Result<Value, String> {
    reg(&state).and_then(|registry| remove_project(registry, &name))
}

#[tauri::command]
fn gui_use_project(state: State<'_, Registry>, name: String) -> Result<Value, String> {
    reg(&state).and_then(|registry| use_project(registry, &name))
}

#[tauri::command]
fn gui_project_status(
    state: State<'_, Registry>,
    project: Option<String>,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| project_status(registry, project.as_deref()))
}

#[tauri::command]
fn gui_code_graph(
    state: State<'_, Registry>,
    project: Option<String>,
    level: String,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| code_graph(registry, project.as_deref(), &level))
}

#[tauri::command]
fn gui_get_config(state: State<'_, Registry>, project: Option<String>) -> Result<Value, String> {
    reg(&state).and_then(|registry| get_config(registry, project.as_deref()))
}

#[tauri::command]
fn gui_set_config(
    state: State<'_, Registry>,
    project: Option<String>,
    key: String,
    value: Value,
    dry_run: bool,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| set_config(registry, project.as_deref(), &key, &value, dry_run))
}

#[tauri::command]
fn gui_list_plugins(state: State<'_, Registry>, project: Option<String>) -> Result<Value, String> {
    reg(&state).and_then(|registry| list_plugins(registry, project.as_deref()))
}

#[tauri::command]
fn gui_set_plugin_enabled(
    state: State<'_, Registry>,
    project: Option<String>,
    name: String,
    enabled: bool,
) -> Result<Value, String> {
    reg(&state)
        .and_then(|registry| set_plugin_enabled(registry, project.as_deref(), &name, enabled))
}

#[tauri::command]
fn gui_pm_brief(
    state: State<'_, Registry>,
    project: Option<String>,
    ticket: String,
    shareable: bool,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| pm_brief(registry, project.as_deref(), &ticket, shareable))
}

#[tauri::command]
fn gui_pm_decide(
    state: State<'_, Registry>,
    project: Option<String>,
    ticket: String,
    decision: String,
    note: Option<String>,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| {
        pm_decide(
            registry,
            project.as_deref(),
            &ticket,
            &decision,
            note.as_deref(),
        )
    })
}

#[tauri::command]
fn gui_gate_resolve(
    state: State<'_, Registry>,
    project: Option<String>,
    ticket: String,
    outcome: String,
    note: Option<String>,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| {
        gate_resolve(
            registry,
            project.as_deref(),
            &ticket,
            &outcome,
            note.as_deref(),
        )
    })
}

#[tauri::command]
fn gui_probe_hardware() -> Result<Value, String> {
    probe_hardware()
}

#[tauri::command]
fn gui_wizard_check(state: State<'_, Registry>, project: Option<String>) -> Result<Value, String> {
    reg(&state).and_then(|registry| wizard_check(registry, project.as_deref()))
}

#[tauri::command]
fn gui_onboard_repo(
    state: State<'_, Registry>,
    name: String,
    repo_path: String,
    state_root: Option<String>,
    dry_run: bool,
) -> Result<Value, String> {
    let state_root = state_root.filter(|s| !s.is_empty()).map(PathBuf::from);
    reg(&state).and_then(|registry| {
        onboard_repo(
            registry,
            &name,
            Path::new(&repo_path),
            state_root.as_deref(),
            dry_run,
        )
    })
}

/// Build and run the desktop app: the registry path is resolved once,
/// managed as Tauri state, and the event loop starts.
pub fn run() {
    let registry = Registry(fabricate_core::projects::registry_path_from_env());
    tauri::Builder::default()
        .manage(registry)
        .invoke_handler(tauri::generate_handler![
            gui_registry_path,
            gui_list_projects,
            gui_add_project,
            gui_remove_project,
            gui_use_project,
            gui_project_status,
            gui_code_graph,
            gui_get_config,
            gui_set_config,
            gui_list_plugins,
            gui_set_plugin_enabled,
            gui_pm_brief,
            gui_pm_decide,
            gui_gate_resolve,
            gui_probe_hardware,
            gui_wizard_check,
            gui_onboard_repo
        ])
        .run(tauri::generate_context!())
        .expect("error while running the tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_error_propagates_as_err() {
        let state = Registry(Err("no registry".to_owned()));
        assert_eq!(reg(&state), Err("no registry".to_owned()));
    }

    #[test]
    fn list_projects_on_a_missing_registry_is_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let registry = dir.path().join("projects.toml");
        let value = list_projects(&registry).expect("a missing registry is empty");
        assert_eq!(value["projects"], json!([]));
    }
}
