//! The multi-project registry (s31): a user-level registry file listing
//! the projects `{name, config path}` one Fabricate install manages, plus
//! the selected one. Edits (add, remove, use) go through one write
//! pipeline that re-validates the whole file and writes atomically. No
//! timers, no threads, no polling.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{json, Value};
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, Value as TomlValue};

use crate::atomic;
use crate::config::Config;
use crate::config_edit;
use crate::event::Event;

/// One listed project: its name and the absolute path of its
/// `fabricate.toml`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectEntry {
    pub name: String,
    pub config: PathBuf,
}

/// The registry: the listed projects and, optionally, the selected one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Registry {
    pub selected: Option<String>,
    pub projects: Vec<ProjectEntry>,
}

/// The project name rule: 1-64 characters of `[a-z0-9._-]`, starting with
/// a letter or digit.
pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("must not be empty".to_owned());
    }
    if name.len() > 64 {
        return Err("must be at most 64 characters".to_owned());
    }
    if !name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
    {
        return Err("must start with a letter or digit".to_owned());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
    {
        return Err("must be lowercase letters, digits, '.', '_' or '-'".to_owned());
    }
    Ok(())
}

/// The config path rule: non-empty, absolute, no control characters.
fn validate_config(path: &str) -> Result<PathBuf, String> {
    if path.is_empty() {
        return Err("must not be empty".to_owned());
    }
    if path.chars().any(|c| c.is_control()) {
        return Err("must not contain control characters".to_owned());
    }
    if !Path::new(path).is_absolute() {
        return Err("must be an absolute path".to_owned());
    }
    Ok(PathBuf::from(path))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRegistry {
    #[serde(default)]
    selected: Option<String>,
    #[serde(default)]
    projects: Vec<RawProject>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProject {
    name: String,
    config: String,
}

/// Parse and validate a registry file. This is the one validation place:
/// unknown fields, bad or duplicate names, bad config paths and a
/// `selected` naming no project are all refused here, each error naming
/// the problem.
pub fn parse(text: &str) -> Result<Registry, String> {
    let raw: RawRegistry = toml::from_str(text).map_err(|e| format!("invalid registry: {e}"))?;
    let mut seen = HashSet::new();
    let mut projects = Vec::with_capacity(raw.projects.len());
    for p in raw.projects {
        validate_name(&p.name)
            .map_err(|e| format!("project `{}` has an invalid name: {e}", p.name))?;
        let config = validate_config(&p.config)
            .map_err(|e| format!("project `{}` has an invalid config path: {e}", p.name))?;
        if !seen.insert(p.name.clone()) {
            return Err(format!("project `{}` is declared more than once", p.name));
        }
        projects.push(ProjectEntry {
            name: p.name,
            config,
        });
    }
    let selected = raw.selected;
    if let Some(s) = &selected {
        if !projects.iter().any(|p| &p.name == s) {
            return Err(format!("selected project `{s}` is not listed"));
        }
    }
    Ok(Registry { selected, projects })
}

/// Load the registry at `path`: a missing file is an empty registry; an
/// unreadable or invalid file is an error naming the path.
pub fn load(path: &Path) -> Result<Registry, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Registry::default()),
        Err(e) => return Err(format!("cannot read registry {}: {e}", path.display())),
    };
    parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// `load` with its error typed: an unreadable or invalid registry file
/// is [`ResolveError::RegistryUnreadable`] (the same message text); a
/// missing file is an empty registry, as `load` does.
pub fn load_checked(path: &Path) -> Result<Registry, ResolveError> {
    load(path).map_err(ResolveError::RegistryUnreadable)
}

/// The one edit pipeline for the registry file: read it (a missing file
/// is empty text), validate it with `parse`, apply `edit` to the
/// toml_edit document (comments kept), re-validate the whole new text
/// with `parse`, and — unless `dry_run` or nothing changed — create the
/// parent directory and write atomically. Unless `dry_run`, the whole
/// read -> modify -> validate -> write cycle runs under the shared
/// `atomic::lock_for_edit` lock, so concurrent edits serialize. Returns
/// the registry before and after the edit and whether a write happened.
/// Nothing is written when the new text would no longer load.
fn edit_registry(
    path: &Path,
    dry_run: bool,
    edit: impl FnOnce(&mut DocumentMut, &Registry) -> Result<(), String>,
) -> Result<(Registry, Registry, bool), String> {
    let _lock = if dry_run {
        None
    } else {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        Some(
            atomic::lock_for_edit(path)
                .map_err(|e| format!("cannot lock registry {}: {e}", path.display()))?,
        )
    };
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read registry {}: {e}", path.display())),
    };
    let before = parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e| format!("{}: invalid registry: {e}", path.display()))?;
    edit(&mut doc, &before)?;

    let new_text = doc.to_string();
    let after = parse(&new_text).map_err(|e| format!("registry would no longer load: {e}"))?;

    let written = if dry_run || new_text == text {
        false
    } else {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        atomic::write_bytes_atomic(path, new_text.as_bytes())
            .map_err(|e| format!("cannot write registry {}: {e}", path.display()))?;
        true
    };
    Ok((before, after, written))
}

/// Where the registry lives: `FABRICATE_PROJECTS` (non-empty) wins; else
/// `XDG_CONFIG_HOME` (non-empty, absolute) + `fabricate/projects.toml`;
/// else `HOME` + `.config/fabricate/projects.toml`.
pub fn registry_path(env: &dyn Fn(&str) -> Option<String>) -> Result<PathBuf, String> {
    if let Some(p) = env("FABRICATE_PROJECTS") {
        if !p.is_empty() {
            return Ok(PathBuf::from(p));
        }
    }
    if let Some(x) = env("XDG_CONFIG_HOME") {
        if !x.is_empty() && Path::new(&x).is_absolute() {
            return Ok(Path::new(&x).join("fabricate/projects.toml"));
        }
    }
    if let Some(h) = env("HOME") {
        if !h.is_empty() && Path::new(&h).is_absolute() {
            return Ok(Path::new(&h).join(".config/fabricate/projects.toml"));
        }
    }
    Err("cannot locate the project registry (set FABRICATE_PROJECTS)".to_owned())
}

/// `registry_path` against the real environment.
pub fn registry_path_from_env() -> Result<PathBuf, String> {
    registry_path(&|k| std::env::var(k).ok())
}

/// The typed failure of [`resolve_checked`]: `Unknown` when the name is
/// not registered (or nothing is selected), `RegistryUnreadable` when
/// the registry file itself cannot be read or parsed, and `Other` for
/// any other failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    Unknown(String),
    RegistryUnreadable(String),
    Other(String),
}

impl std::fmt::Display for ResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ResolveError::Unknown(m)
            | ResolveError::RegistryUnreadable(m)
            | ResolveError::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for ResolveError {}

/// The config path of the named project, or of the selected one when
/// `project` is `None`, with the typed error: an unregistered name (or
/// no selection) is `Unknown`, anything else `Other`.
pub fn resolve_checked(reg: &Registry, project: Option<&str>) -> Result<PathBuf, ResolveError> {
    let name = match project {
        Some(n) => n,
        None => reg
            .selected
            .as_deref()
            .ok_or_else(|| ResolveError::Unknown("no project selected".to_owned()))?,
    };
    reg.projects
        .iter()
        .find(|p| p.name == name)
        .map(|p| p.config.clone())
        .ok_or_else(|| ResolveError::Unknown(format!("unknown project {name}")))
}

/// The config path of the named project, or of the selected one when
/// `project` is `None`.
pub fn resolve(reg: &Registry, project: Option<&str>) -> Result<PathBuf, String> {
    resolve_checked(reg, project).map_err(|e| e.to_string())
}

/// The registry at `path` as one JSON object: the path, the selected
/// name, each project (with whether its config file exists and whether it
/// is the selected one) and the total count.
pub fn list_projects(path: &Path) -> Result<Value, String> {
    let reg = load(path)?;
    let projects: Vec<Value> = reg
        .projects
        .iter()
        .map(|p| {
            json!({
                "name": p.name,
                "config": p.config.to_string_lossy(),
                "selected": reg.selected.as_deref() == Some(p.name.as_str()),
                "exists": p.config.is_file(),
            })
        })
        .collect();
    Ok(json!({
        "registry": path.to_string_lossy(),
        "selected": reg.selected,
        "projects": projects,
        "counts": { "total": projects.len() },
    }))
}

/// The reason a listed project's status could not be computed (s37a):
/// its config does not load.
pub const REASON_CONFIG_UNLOADABLE: &str = "config_unloadable";

/// The reason a listed project's status could not be computed (s38a):
/// its config loaded but the status summary itself failed.
pub const REASON_STATUS_FAILED: &str = "status_failed";

/// [`list_projects`] with each project's compact status added (s37a,
/// s38a): the entry keeps every existing field and gains `"status"` —
/// the [`crate::project_view::project_summary`] of its loaded config —
/// or, when the status cannot be computed, `"status": null` plus
/// `"error": { "reason", "message" }`, where the reason is
/// [`REASON_CONFIG_UNLOADABLE`] when the config does not load and
/// [`REASON_STATUS_FAILED`] when it loads but the summary fails. A
/// healthy entry has no `"error"` key; the registry-level fields are
/// unchanged, and a registry that cannot be read is an `Err` exactly as
/// [`list_projects`].
pub fn list_projects_status(path: &Path) -> Result<Value, String> {
    let v = list_projects(path)?;
    let projects = v["projects"].as_array().cloned().unwrap_or_default();
    let mut out = Vec::with_capacity(projects.len());
    for p in projects {
        let mut entry = p;
        let config = entry["config"].as_str().unwrap_or("");
        let status = match Config::load_resolved(Path::new(config)) {
            Ok(cfg) => {
                crate::project_view::project_summary(&cfg).map_err(|e| (REASON_STATUS_FAILED, e))
            }
            Err(e) => Err((REASON_CONFIG_UNLOADABLE, e.to_string())),
        };
        match status {
            Ok(status) => entry["status"] = status,
            Err((reason, message)) => set_status_error(&mut entry, reason, message),
        }
        out.push(entry);
    }
    let mut v = v;
    v["projects"] = Value::Array(out);
    Ok(v)
}

/// The one place the failed-status entry shape is written (s38a):
/// `"status": null` plus `"error": { "reason", "message" }`.
fn set_status_error(entry: &mut Value, reason: &str, message: String) {
    entry["status"] = Value::Null;
    entry["error"] = json!({ "reason": reason, "message": message });
}

/// One table cell: the number as text, or "-" when absent.
fn cell(v: &Value) -> String {
    v.as_u64()
        .map(|n| n.to_string())
        .unwrap_or_else(|| "-".to_owned())
}

/// The coverage cell: the percent as text (87 -> "87%", 87.5 ->
/// "87.5%"), or "-" when absent or not a number.
fn coverage_cell(v: &Value) -> String {
    match v {
        Value::Number(n) if n.is_u64() => format!("{}%", n.as_u64().unwrap()),
        Value::Number(n) if n.is_f64() => format!("{}%", n.as_f64().unwrap()),
        _ => "-".to_owned(),
    }
}

/// The stages cell: "plan=1,code=2" in stage-name order (the pipeline
/// order of [`crate::timing::STAGES`], unknown stages last, in
/// alphabetical order), or "-" when there are no open stages.
fn stages_cell(v: &Value) -> String {
    let Some(m) = v.as_object() else {
        return "-".to_owned();
    };
    let mut entries: Vec<(&String, u64)> = m
        .iter()
        .filter_map(|(k, c)| c.as_u64().map(|n| (k, n)))
        .collect();
    if entries.is_empty() {
        return "-".to_owned();
    }
    let pos = |k: &str| {
        crate::timing::STAGES
            .iter()
            .position(|s| *s == k)
            .unwrap_or(usize::MAX)
    };
    entries.sort_by(|a, b| pos(a.0).cmp(&pos(b.0)).then_with(|| a.0.cmp(b.0)));
    entries
        .iter()
        .map(|(k, n)| format!("{k}={n}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// The merge-train cell: "<queued>/<head or ->/<ok|failed|->" with no
/// spaces, from the compact `status.merge_train` (`queued`, `head`,
/// `deploy_ok`); a missing object or field renders that part as "-".
fn merge_train_cell(v: &Value) -> String {
    let head = v["head"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| "-".to_owned());
    let deploy = match v["deploy_ok"] {
        Value::Bool(true) => "ok".to_owned(),
        Value::Bool(false) => "failed".to_owned(),
        _ => "-".to_owned(),
    };
    format!("{}/{}/{}", cell(&v["queued"]), head, deploy)
}

/// The value [`list_projects_status`] returns as a plain text table
/// (s37a): a header line, then one line per project with the columns
/// SELECTED ("*" or ""), NAME, OPEN, IN_PROGRESS, ATTENTION, OVERDUE
/// (count), COVERAGE ("87%" or "-"), STAGES ("plan=1,code=2" in
/// stage-name order, or "-") and MERGE_TRAIN
/// ("<queued>/<head or ->/<ok|failed|->", or "-" when the status is
/// null; a missing `merge_train` object or field renders that part as
/// "-"). Columns are padded to align and separated by two spaces,
/// except the last column, which is never padded; a project whose
/// status is null shows "-" in the numeric columns and in MERGE_TRAIN
/// and "error: <reason>" in STAGES. No projects render the single line
/// "no projects registered". No line ends in whitespace and the output
/// ends with a newline.
pub fn render_status_table(v: &Value) -> String {
    let projects = v["projects"].as_array().cloned().unwrap_or_default();
    if projects.is_empty() {
        return "no projects registered\n".to_owned();
    }
    let header = [
        "SELECTED",
        "NAME",
        "OPEN",
        "IN_PROGRESS",
        "ATTENTION",
        "OVERDUE",
        "COVERAGE",
        "STAGES",
        "MERGE_TRAIN",
    ];
    let mut rows: Vec<Vec<String>> = Vec::with_capacity(projects.len());
    for p in &projects {
        let selected = if p["selected"] == json!(true) {
            "*".to_owned()
        } else {
            String::new()
        };
        let name = p["name"].as_str().unwrap_or("").to_owned();
        let status = &p["status"];
        let (open, in_progress, attention, overdue, coverage, stages, merge_train) =
            if status.is_null() {
                let reason = p["error"]["reason"]
                    .as_str()
                    .unwrap_or(REASON_CONFIG_UNLOADABLE);
                (
                    "-".to_owned(),
                    "-".to_owned(),
                    "-".to_owned(),
                    "-".to_owned(),
                    "-".to_owned(),
                    format!("error: {reason}"),
                    "-".to_owned(),
                )
            } else {
                (
                    cell(&status["tickets"]["open"]),
                    cell(&status["tickets"]["in_progress"]),
                    cell(&status["attention"]),
                    status["overdue"]
                        .as_array()
                        .map(|a| a.len().to_string())
                        .unwrap_or_else(|| "-".to_owned()),
                    coverage_cell(&status["coverage_percent"]),
                    stages_cell(&status["stages"]),
                    merge_train_cell(&status["merge_train"]),
                )
            };
        rows.push(vec![
            selected,
            name,
            open,
            in_progress,
            attention,
            overdue,
            coverage,
            stages,
            merge_train,
        ]);
    }
    let mut widths: Vec<usize> = header.iter().map(|h| h.len()).collect();
    for row in &rows {
        for (i, c) in row.iter().enumerate() {
            widths[i] = widths[i].max(c.len());
        }
    }
    let header_cells: Vec<String> = header.iter().map(|h| h.to_string()).collect();
    let mut lines = Vec::with_capacity(rows.len() + 1);
    let fmt = |row: &[String]| -> String {
        row.iter()
            .enumerate()
            .map(|(i, c)| {
                if i + 1 < row.len() {
                    format!("{c:<w$}", w = widths[i])
                } else {
                    c.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("  ")
    };
    lines.push(fmt(&header_cells));
    for row in &rows {
        lines.push(fmt(row));
    }
    format!("{}\n", lines.join("\n"))
}

/// Emit the `projects.changed` audit event for the project whose config
/// is at `config_path`, into that project's own inbox: its config is
/// loaded with `Config::load_resolved` and the event goes through the
/// shared `config_edit::emit_audit`. A load or emit failure never fails
/// the edit; it is returned so the caller can report it as `audit_error`.
fn audit_project_change(
    config_path: &Path,
    action: &str,
    name: &str,
    selected: Option<&str>,
    previous_selected: Option<&str>,
) -> Result<(), String> {
    let cfg = Config::load_resolved(config_path).map_err(|e| e.to_string())?;
    let event = Event::new(
        "projects.changed",
        "projects",
        json!({
            "action": action,
            "name": name,
            "config": config_path.to_string_lossy(),
            "selected": selected,
            "previous_selected": previous_selected,
        }),
    )
    .expect("the static kind is valid");
    config_edit::emit_audit(config_path, &cfg, &event)
}

/// The shared tail of `add_project`, `remove_project` and `use_project`:
/// when a real write happened, emit the `projects.changed` audit event
/// into the project's own inbox, reporting any failure as `audit_error`
/// on `result`, and return `result`.
fn finish_edit(
    mut result: Value,
    written: bool,
    config: &Path,
    action: &str,
    name: &str,
    selected: Option<&str>,
    previous_selected: Option<&str>,
) -> Value {
    if written {
        if let Err(e) = audit_project_change(config, action, name, selected, previous_selected) {
            result["audit_error"] = json!(e);
        }
    }
    result
}

/// Add a project to the registry at `path`: the name goes through
/// `validate_name`, the config must be absolute and load through
/// `Config::load_resolved`, and the name must not be listed yet. The
/// stored config path is canonicalized (`..` segments and symlinks
/// resolved). The entry is appended through the shared edit pipeline;
/// the first project added to an empty registry also becomes the
/// selected one. A real write is audited as a `projects.changed` event
/// in the project's own inbox.
pub fn add_project(path: &Path, name: &str, config: &Path, dry_run: bool) -> Result<Value, String> {
    validate_name(name).map_err(|e| format!("project `{name}` has an invalid name: {e}"))?;
    if !config.is_absolute() {
        return Err(format!(
            "project {name}: config cannot be loaded: must be an absolute path"
        ));
    }
    let config = std::fs::canonicalize(config)
        .map_err(|e| format!("project {name}: config cannot be loaded: {e}"))?;
    Config::load_resolved(&config)
        .map_err(|e| format!("project {name}: config cannot be loaded: {e}"))?;
    let config_str = config.to_string_lossy().into_owned();
    let (before, after, written) = edit_registry(path, dry_run, |doc, reg| {
        if reg.projects.iter().any(|p| p.name == name) {
            return Err(format!("project {name} already exists"));
        }
        if reg.projects.is_empty() {
            doc.insert("selected", Item::Value(TomlValue::from(name)));
        }
        let mut table = Table::new();
        table.insert("name", Item::Value(TomlValue::from(name)));
        table.insert("config", Item::Value(TomlValue::from(config_str.as_str())));
        if !doc.contains_key("projects") {
            doc.insert("projects", Item::ArrayOfTables(ArrayOfTables::new()));
        }
        let aot = doc
            .get_mut("projects")
            .and_then(Item::as_array_of_tables_mut)
            .ok_or_else(|| {
                "registry would no longer load: `projects` is not an array of tables".to_owned()
            })?;
        aot.push(table);
        Ok(())
    })?;
    let result = json!({
        "ok": true,
        "action": "added",
        "project": { "name": name, "config": config_str },
        "selected": after.selected,
        "dry_run": dry_run,
    });
    Ok(finish_edit(
        result,
        written,
        &config,
        "added",
        name,
        after.selected.as_deref(),
        before.selected.as_deref(),
    ))
}

/// Remove the project named `name` from the registry at `path`, through
/// the shared edit pipeline: exactly that entry goes, every other entry
/// and comment stays, and removing the selected project clears
/// `selected`.
pub fn remove_project(path: &Path, name: &str, dry_run: bool) -> Result<Value, String> {
    let (before, after, written) = edit_registry(path, dry_run, |doc, reg| {
        let pos = reg
            .projects
            .iter()
            .position(|p| p.name == name)
            .ok_or_else(|| format!("unknown project {name}"))?;
        let aot = doc
            .get_mut("projects")
            .and_then(Item::as_array_of_tables_mut)
            .ok_or_else(|| {
                "registry would no longer load: `projects` is not an array of tables".to_owned()
            })?;
        aot.remove(pos);
        if reg.selected.as_deref() == Some(name) {
            doc.remove("selected");
        }
        Ok(())
    })?;
    let removed = before
        .projects
        .iter()
        .find(|p| p.name == name)
        .expect("the edit found the project");
    let result = json!({
        "ok": true,
        "action": "removed",
        "project": { "name": removed.name, "config": removed.config.to_string_lossy() },
        "selected": after.selected,
        "dry_run": dry_run,
    });
    Ok(finish_edit(
        result,
        written,
        &removed.config,
        "removed",
        &removed.name,
        after.selected.as_deref(),
        before.selected.as_deref(),
    ))
}

/// Select the project named `name` in the registry at `path`, through
/// the shared edit pipeline.
pub fn use_project(path: &Path, name: &str, dry_run: bool) -> Result<Value, String> {
    let (before, _, written) = edit_registry(path, dry_run, |doc, reg| {
        if !reg.projects.iter().any(|p| p.name == name) {
            return Err(format!("unknown project {name}"));
        }
        doc.insert("selected", Item::Value(TomlValue::from(name)));
        Ok(())
    })?;
    let entry = before
        .projects
        .iter()
        .find(|p| p.name == name)
        .expect("the edit found the project");
    let result = json!({
        "ok": true,
        "action": "selected",
        "project": { "name": entry.name, "config": entry.config.to_string_lossy() },
        "selected": name,
        "dry_run": dry_run,
    });
    Ok(finish_edit(
        result,
        written,
        &entry.config,
        "selected",
        &entry.name,
        Some(name),
        before.selected.as_deref(),
    ))
}
