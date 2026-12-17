//! The GUI's headless command layer (s45): every function wraps an
//! existing core function and has no logic of its own. Each takes the
//! project registry path explicitly and an optional named project (the
//! registry's selected project when `None`) and returns JSON or a
//! human-readable error. No timers.

use std::path::Path;

use serde_json::{json, Value};

use crate::config::Config;
use crate::mcp;

/// Resolve the named project (or the selected one) to its name and
/// loaded config, mapping the project error to its message.
fn resolve(registry: &Path, project: Option<&str>) -> Result<(String, Config), String> {
    mcp::load_project_config(registry, project).map_err(|e| e.message)
}

/// Wraps `projects::list_projects_status`: the registered projects with their config paths, the selected one and each project's compact status (or its error).
pub fn list_projects(registry: &Path) -> Result<Value, String> {
    crate::projects::list_projects_status(registry)
}

/// Wraps `projects::add_project`: add a project to the registry (first added becomes the selected one).
pub fn add_project(registry: &Path, name: &str, config: &Path) -> Result<Value, String> {
    crate::projects::add_project(registry, name, config, false)
}

/// Wraps `projects::remove_project`: remove a project from the registry by name.
pub fn remove_project(registry: &Path, name: &str) -> Result<Value, String> {
    crate::projects::remove_project(registry, name, false)
}

/// Wraps `projects::use_project`: select a project in the registry.
pub fn use_project(registry: &Path, name: &str) -> Result<Value, String> {
    crate::projects::use_project(registry, name, false)
}

/// Wraps `project_view::project_status` (and `project_view::summarize`): the project's status and its summary, named.
pub fn project_status(registry: &Path, project: Option<&str>) -> Result<Value, String> {
    let (name, cfg) = resolve(registry, project)?;
    let status = crate::project_view::project_status(&cfg)?;
    Ok(json!({
        "project": name,
        "config": cfg.source_file()?.to_string_lossy(),
        "status": status,
        "summary": crate::project_view::summarize(&status),
    }))
}

/// Wraps `code_graph::graph_at_level`: the managed repo's code dependency graph at `level` ("crate" or "module").
pub fn code_graph(registry: &Path, project: Option<&str>, level: &str) -> Result<Value, String> {
    let (_, cfg) = resolve(registry, project)?;
    crate::code_graph::graph_at_level(&cfg, level)
}

/// Wraps `config_view::config_view`: the project's configuration, with no secret values.
pub fn get_config(registry: &Path, project: Option<&str>) -> Result<Value, String> {
    let (_, cfg) = resolve(registry, project)?;
    Ok(crate::config_view::config_view(&cfg))
}

/// Wraps `config_edit::set_config`: change one setting in the project's fabricate.toml by key; a dry run validates without writing.
pub fn set_config(
    registry: &Path,
    project: Option<&str>,
    key: &str,
    value: &Value,
    dry_run: bool,
) -> Result<Value, String> {
    let (_, cfg) = resolve(registry, project)?;
    crate::config_edit::set_config(cfg.source_file()?, key, value, dry_run)
}

/// Wraps `plugins::list_plugins`: the plugin/source registry in the project's fabricate.toml.
pub fn list_plugins(registry: &Path, project: Option<&str>) -> Result<Value, String> {
    let (_, cfg) = resolve(registry, project)?;
    crate::plugins::list_plugins(&cfg, None)
}

/// Wraps `plugins::set_plugin_enabled`: enable or disable one plugin in the project's fabricate.toml by name.
pub fn set_plugin_enabled(
    registry: &Path,
    project: Option<&str>,
    name: &str,
    enabled: bool,
) -> Result<Value, String> {
    let (_, cfg) = resolve(registry, project)?;
    crate::plugins::set_plugin_enabled(cfg.source_file()?, name, enabled, false)
}

/// Wraps `pm::briefing`: the plant manager's briefing for a ticket, with the local paths taken out when `shareable`.
pub fn pm_brief(
    registry: &Path,
    project: Option<&str>,
    ticket: &str,
    shareable: bool,
) -> Result<Value, String> {
    let (name, cfg) = resolve(registry, project)?;
    let briefing = crate::pm::briefing(&cfg, ticket, shareable)?;
    Ok(json!({
        "project": name,
        "ticket": ticket,
        "shareable": shareable,
        "briefing": briefing,
    }))
}

/// Wraps `pm::decide_record`: record the plant manager's decision (approve, revise or respec) on a ticket's latest review, posting it when configured.
pub fn pm_decide(
    registry: &Path,
    project: Option<&str>,
    ticket: &str,
    decision: &str,
    note: Option<&str>,
) -> Result<Value, String> {
    let decision = crate::pm::Decision::parse(decision)
        .ok_or_else(|| format!("'{decision}' is not a decision; use approve|revise|respec"))?;
    let (_, cfg) = resolve(registry, project)?;
    crate::pm::decide_record(&cfg, ticket, decision, note, "gui")
}

/// Wraps `gate::resolve_record`: resolve a gate held on a ticket (pass or fail) by a `gate.resolve` event in the project's inbox.
pub fn gate_resolve(
    registry: &Path,
    project: Option<&str>,
    ticket: &str,
    outcome: &str,
    note: Option<&str>,
) -> Result<Value, String> {
    let (_, cfg) = resolve(registry, project)?;
    crate::gate::resolve_record(&cfg, ticket, outcome, note.unwrap_or(""), "gui", "gui")
}
