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

fn list_tickets(registry: &Path, project: Option<&str>) -> Result<Value, String> {
    fabricate_core::gui_api::list_tickets(registry, project)
}

fn get_ticket(registry: &Path, project: Option<&str>, ticket: &str) -> Result<Value, String> {
    fabricate_core::gui_api::get_ticket(registry, project, ticket)
}

fn open_ticket(
    registry: &Path,
    project: Option<&str>,
    ticket: &str,
    base: Option<&str>,
) -> Result<Value, String> {
    fabricate_core::gui_api::open_ticket(registry, project, ticket, base)
}

#[allow(clippy::too_many_arguments)]
fn add_plugin(
    registry: &Path,
    project: Option<&str>,
    name: &str,
    kind: &str,
    source: &str,
    version: Option<&str>,
    enabled: bool,
    dry_run: bool,
) -> Result<Value, String> {
    fabricate_core::gui_api::add_plugin(
        registry, project, name, kind, source, version, enabled, dry_run,
    )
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

fn probe_network(targets: Option<String>, include_lan: Option<bool>) -> Result<Value, String> {
    fabricate_core::gui_api::probe_network(targets.as_deref(), include_lan.unwrap_or(false))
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

fn list_remotes(registry: &Path) -> Result<Value, String> {
    fabricate_core::gui_api::list_remotes(registry)
}

fn add_remote(
    registry: &Path,
    name: &str,
    url: &str,
    auth_mode: fabricate_core::remotes::AuthMode,
    token_env: &str,
    basic_user_env: Option<&str>,
) -> Result<Value, String> {
    fabricate_core::gui_api::add_remote_with_auth(
        registry,
        name,
        url,
        auth_mode,
        token_env,
        basic_user_env,
    )
}

/// One auth mode from the GUI's lowercase strings: `bearer` (the
/// default), `basic` or `none`.
fn parse_auth_mode(mode: Option<&str>) -> Result<fabricate_core::remotes::AuthMode, String> {
    Ok(match mode {
        None | Some("bearer") => fabricate_core::remotes::AuthMode::Bearer,
        Some("basic") => fabricate_core::remotes::AuthMode::Basic,
        Some("none") => fabricate_core::remotes::AuthMode::None,
        Some(other) => {
            return Err(format!(
                "unknown auth mode {other:?}; use bearer, basic or none"
            ))
        }
    })
}

fn remove_remote(registry: &Path, name: &str) -> Result<Value, String> {
    fabricate_core::gui_api::remove_remote(registry, name)
}

fn test_remote(registry: &Path, name: &str) -> Result<Value, String> {
    fabricate_core::gui_api::test_remote(registry, name)
}

fn remote_call(
    registry: &Path,
    remote: &str,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    fabricate_core::gui_api::remote_call(registry, remote, method, params)
}

/// The external-link rule (s48b): only `https://github.com/` links with
/// a non-empty remainder, and no ASCII whitespace, control characters or
/// backslashes anywhere.
fn validate_github_url(url: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("https://github.com/")
        .ok_or_else(|| "must start with https://github.com/".to_owned())?;
    if rest.is_empty() {
        return Err("must name a path after https://github.com/".to_owned());
    }
    if url
        .chars()
        .any(|c| c.is_ascii_whitespace() || c.is_ascii_control())
    {
        return Err("must not contain whitespace or control characters".to_owned());
    }
    if url.contains('\\') {
        return Err("must not contain a backslash".to_owned());
    }
    Ok(())
}

/// Open a validated GitHub URL in the system browser. The opener is
/// spawned, not waited on: `xdg-open` on Linux, `open` on macOS,
/// `cmd /C start ""` on Windows.
fn open_external_url(url: &str) -> Result<Value, String> {
    validate_github_url(url)?;
    let (program, args): (&str, Vec<&str>) = if cfg!(target_os = "macos") {
        ("open", vec![url])
    } else if cfg!(target_os = "windows") {
        ("cmd", vec!["/C", "start", "", url])
    } else {
        ("xdg-open", vec![url])
    };
    std::process::Command::new(program)
        .args(args)
        .spawn()
        .map_err(|e| format!("cannot open {url} in the browser: {e}"))?;
    Ok(json!({ "opened": url }))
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
fn gui_list_tickets(state: State<'_, Registry>, project: Option<String>) -> Result<Value, String> {
    reg(&state).and_then(|registry| list_tickets(registry, project.as_deref()))
}

#[tauri::command]
fn gui_get_ticket(
    state: State<'_, Registry>,
    project: Option<String>,
    ticket: String,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| get_ticket(registry, project.as_deref(), &ticket))
}

#[tauri::command]
fn gui_open_ticket(
    state: State<'_, Registry>,
    project: Option<String>,
    ticket: String,
    base: Option<String>,
) -> Result<Value, String> {
    reg(&state)
        .and_then(|registry| open_ticket(registry, project.as_deref(), &ticket, base.as_deref()))
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn gui_add_plugin(
    state: State<'_, Registry>,
    project: Option<String>,
    name: String,
    kind: String,
    source: String,
    version: Option<String>,
    enabled: bool,
    dry_run: bool,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| {
        add_plugin(
            registry,
            project.as_deref(),
            &name,
            &kind,
            &source,
            version.as_deref(),
            enabled,
            dry_run,
        )
    })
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
fn gui_probe_network(targets: Option<String>, include_lan: Option<bool>) -> Result<Value, String> {
    probe_network(targets, include_lan)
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

#[tauri::command]
fn gui_list_remotes(state: State<'_, Registry>) -> Result<Value, String> {
    reg(&state).and_then(list_remotes)
}

#[tauri::command]
fn gui_add_remote(
    state: State<'_, Registry>,
    name: String,
    url: String,
    token_env: String,
    auth_mode: Option<String>,
    basic_user_env: Option<String>,
) -> Result<Value, String> {
    let mode = parse_auth_mode(auth_mode.as_deref())?;
    reg(&state).and_then(|registry| {
        add_remote(
            registry,
            &name,
            &url,
            mode,
            &token_env,
            basic_user_env.as_deref(),
        )
    })
}

#[tauri::command]
fn gui_remove_remote(state: State<'_, Registry>, name: String) -> Result<Value, String> {
    reg(&state).and_then(|registry| remove_remote(registry, &name))
}

#[tauri::command]
fn gui_test_remote(state: State<'_, Registry>, name: String) -> Result<Value, String> {
    reg(&state).and_then(|registry| test_remote(registry, &name))
}

#[tauri::command]
fn gui_test_remote_draft(
    url: String,
    auth_mode: Option<String>,
    token_env: Option<String>,
    basic_user_env: Option<String>,
) -> Result<Value, String> {
    let mode = parse_auth_mode(auth_mode.as_deref())?;
    fabricate_core::gui_api::test_remote_draft(
        &url,
        mode,
        token_env.as_deref().unwrap_or(""),
        basic_user_env.as_deref(),
    )
}

#[tauri::command]
fn gui_remote_call(
    state: State<'_, Registry>,
    remote: String,
    method: String,
    params: Value,
) -> Result<Value, String> {
    reg(&state).and_then(|registry| remote_call(registry, &remote, &method, params))
}

#[tauri::command]
fn gui_open_external_url(url: String) -> Result<Value, String> {
    open_external_url(&url)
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
            gui_list_tickets,
            gui_get_ticket,
            gui_open_ticket,
            gui_add_plugin,
            gui_list_plugins,
            gui_set_plugin_enabled,
            gui_pm_brief,
            gui_pm_decide,
            gui_gate_resolve,
            gui_probe_hardware,
            gui_probe_network,
            gui_wizard_check,
            gui_onboard_repo,
            gui_list_remotes,
            gui_add_remote,
            gui_remove_remote,
            gui_test_remote,
            gui_test_remote_draft,
            gui_remote_call,
            gui_open_external_url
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

    #[test]
    fn ticket_and_plugin_commands_forward_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("a");
        std::fs::create_dir_all(root.join("checkout")).expect("checkout");
        let cfg = root.join("fabricate.toml");
        std::fs::write(
            &cfg,
            "[factory]\nname = \"a\"\nstate_root = \"state\"\n\n\
             [repo]\nforge = \"github\"\nowner = \"o\"\nname = \"n\"\ncheckout = \"checkout\"\n",
        )
        .expect("write config");
        let registry = dir.path().join("projects.toml");
        fabricate_core::projects::add_project(&registry, "a", &cfg, false).expect("register a");

        assert_eq!(
            list_tickets(&registry, None).expect("list_tickets"),
            json!([])
        );

        let opened = open_ticket(&registry, None, "GH-1", None).expect("open_ticket");
        assert_eq!(opened["kind"], json!("ticket.opened"));
        assert_eq!(opened["ticket"], json!("GH-1"));
        assert!(open_ticket(&registry, None, "   ", None).is_err());

        let detail = get_ticket(&registry, None, "GH-1").expect("get_ticket");
        assert_eq!(detail["ticket"], json!("GH-1"));
        assert_eq!(detail["issue_number"], json!(1));

        let before = std::fs::read(&cfg).expect("read config");
        assert!(add_plugin(&registry, None, "gh", "github", "o/n", None, true, true).is_ok());
        assert_eq!(
            std::fs::read(&cfg).expect("read config"),
            before,
            "a dry run writes nothing"
        );
        assert!(add_plugin(&registry, None, "gh", "github", "o/n", None, true, false).is_ok());
        let plugins = list_plugins(&registry, None).expect("list_plugins");
        assert!(
            plugins["plugins"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["name"] == "gh"),
            "{plugins}"
        );
    }

    #[test]
    fn github_url_validation_accepts_repo_issue_and_pull_links() {
        assert!(validate_github_url("https://github.com/tomtom87/fabricate").is_ok());
        assert!(validate_github_url("https://github.com/o/n/issues/1").is_ok());
        assert!(validate_github_url("https://github.com/o/n/pull/2").is_ok());
    }

    #[test]
    fn github_url_validation_rejects_other_schemes_hosts_and_bad_chars() {
        for bad in [
            "http://github.com/o/n",
            "https://github.com.evil.com/o/n",
            "https://evil.com/o/n",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "https://github.com/",
            "https://github.com/o n",
            "https://github.com/o\nn",
            "https://github.com/o\\n",
        ] {
            assert!(validate_github_url(bad).is_err(), "{bad} must be rejected");
        }
    }

    #[test]
    fn remote_registry_round_trips_without_secrets() {
        let dir = tempfile::tempdir().expect("tempdir");
        let registry = dir.path().join("projects.toml");

        let initial = list_remotes(&registry).expect("list_remotes");
        assert_eq!(initial["remotes"], json!([]));

        let added = add_remote(
            &registry,
            "staging",
            "http://100.1.2.3:7742",
            fabricate_core::remotes::AuthMode::Bearer,
            "FABRICATE_REMOTE_TOKEN",
            None,
        )
        .expect("add_remote");
        assert_eq!(added["added"]["name"], json!("staging"));

        let listed = list_remotes(&registry).expect("list_remotes");
        let remotes = listed["remotes"].as_array().expect("a remotes list");
        assert_eq!(remotes.len(), 1);
        assert_eq!(remotes[0]["name"], json!("staging"));
        assert_eq!(remotes[0]["url"], json!("http://100.1.2.3:7742"));
        assert_eq!(remotes[0]["auth_mode"], json!("bearer"));
        assert_eq!(remotes[0]["token_env"], json!("FABRICATE_REMOTE_TOKEN"));
        assert_eq!(remotes[0]["basic_user_env"], json!(null));
        // 100.1.x is outside the Tailscale CGNAT range 100.64-127.x.
        assert_eq!(remotes[0]["private_route"], json!(false));
        // The entry carries the variable names and booleans, never a
        // secret value: exactly the seven documented keys.
        let mut keys: Vec<&str> = remotes[0]
            .as_object()
            .expect("an entry object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "auth_mode",
                "basic_user_env",
                "name",
                "private_route",
                "token_env",
                "token_set",
                "url"
            ],
            "no secret value may be listed"
        );
        assert!(matches!(remotes[0]["token_set"], Value::Bool(_)));

        let removed = remove_remote(&registry, "staging").expect("remove_remote");
        assert_eq!(removed["removed"]["name"], json!("staging"));
        let after = list_remotes(&registry).expect("list_remotes");
        assert_eq!(after["remotes"], json!([]));
    }
}
