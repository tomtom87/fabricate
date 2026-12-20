//! The GUI's headless command layer (s45): every function wraps an
//! existing core function and has no logic of its own. Each takes the
//! project registry path explicitly and an optional named project (the
//! registry's selected project when `None`) and returns JSON or a
//! human-readable error. No timers.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};

use crate::config::Config;
use crate::mcp;

/// Per-process counter for unique scratch names.
static SCRATCH: AtomicU64 = AtomicU64::new(0);

/// A unique scratch path under the system temp directory.
fn scratch_dir(prefix: &str) -> std::path::PathBuf {
    let n = SCRATCH.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("{prefix}-{}-{n}", std::process::id()))
}

/// Escape `s` as a TOML basic string.
fn toml_basic_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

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
        "repo_url": crate::ticket_view::github_repo_url(&cfg),
    }))
}

/// Wraps `code_graph::graph_at_level`: the managed repo's code dependency graph at `level` ("crate" or "module").
pub fn code_graph(registry: &Path, project: Option<&str>, level: &str) -> Result<Value, String> {
    let (_, cfg) = resolve(registry, project)?;
    crate::code_graph::graph_at_level(&cfg, level)
}

/// Wraps `config_view::config_view`: the project's configuration, with no secret values, plus `fields`, the structured form metadata.
pub fn get_config(registry: &Path, project: Option<&str>) -> Result<Value, String> {
    let (_, cfg) = resolve(registry, project)?;
    let mut v = crate::config_view::config_view(&cfg);
    v["fields"] = json!(crate::config_edit::config_form_fields(&cfg));
    Ok(v)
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

/// Wraps `ticket_view::list`: every tracked ticket with its context.
pub fn list_tickets(registry: &Path, project: Option<&str>) -> Result<Value, String> {
    let (_, cfg) = resolve(registry, project)?;
    Ok(json!(crate::ticket_view::list(&cfg)?))
}

/// Wraps `ticket_view::detail`: the full view of one tracked ticket.
pub fn get_ticket(registry: &Path, project: Option<&str>, ticket: &str) -> Result<Value, String> {
    let (_, cfg) = resolve(registry, project)?;
    crate::ticket_view::detail(&cfg, ticket)
}

/// Open a ticket: emit `ticket.opened` into the project's inbox. An
/// empty or whitespace ticket name is refused before anything is written.
pub fn open_ticket(
    registry: &Path,
    project: Option<&str>,
    ticket: &str,
    base: Option<&str>,
) -> Result<Value, String> {
    let (_, cfg) = resolve(registry, project)?;
    let ticket = ticket.trim();
    if ticket.is_empty() {
        return Err("ticket name must not be empty or whitespace".to_owned());
    }
    let event = crate::event::Event::ticket_opened(ticket, base.filter(|s| !s.trim().is_empty()));
    let inbox = crate::inbox::Inbox::open(&cfg.factory.state_root).map_err(|e| e.to_string())?;
    let path = inbox.emit(&event).map_err(|e| e.to_string())?;
    Ok(json!({
        "event_id": event.id,
        "kind": event.kind,
        "ticket": ticket,
        "file": path,
    }))
}

/// Wraps `plugins::add_plugin`: add one plugin to the project's fabricate.toml.
#[allow(clippy::too_many_arguments)]
pub fn add_plugin(
    registry: &Path,
    project: Option<&str>,
    name: &str,
    kind: &str,
    source: &str,
    version: Option<&str>,
    enabled: bool,
    dry_run: bool,
) -> Result<Value, String> {
    let (_, cfg) = resolve(registry, project)?;
    crate::plugins::add_plugin(
        cfg.source_file()?,
        name,
        kind,
        source,
        version.filter(|s| !s.trim().is_empty()),
        enabled,
        dry_run,
    )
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

/// Wraps `hardware::measure_hardware`, `hardware::assign_tier` and
/// `dispatcher::probe_machine`: this machine's hardware, the tier it
/// reaches, the worktree backend probe and the tools it finds on `PATH`.
/// Read-only: a scratch directory under the system temp dir is removed
/// again, and nothing is written in a project.
pub fn probe_hardware() -> Result<Value, String> {
    let cfg = Config::from_toml_str("[factory]\nname = \"probe\"\nstate_root = \"state\"\n")
        .map_err(|e| format!("cannot build the probe config: {e}"))?;
    let scratch = scratch_dir("fabricate-gui-probe");
    let result = (|| {
        let hardware = crate::hardware::measure_hardware(&cfg, &scratch)
            .map_err(|e| format!("hardware probe: {e}"))?;
        let tier = crate::hardware::assign_tier(&hardware);
        let machine = crate::dispatcher::probe_machine(&cfg);
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        let tools = ["git", "gh", "cargo", "node", "python3"]
            .iter()
            .map(|name| {
                let path = crate::probe::resolve_program(name, &path_var);
                json!({
                    "name": name,
                    "path": path.as_ref().map(|p| p.to_string_lossy().into_owned()),
                    "found": path.is_some(),
                })
            })
            .collect::<Vec<_>>();
        let ram_gib = hardware.ram.total_mb.map(|mb| mb / 1024).unwrap_or(0);
        Ok(json!({
            "hardware": hardware,
            "tier": tier,
            "machine": {
                "git_version": machine.git_version,
                "fs_type": machine.fs_type,
                "reflink": machine.reflink,
                "backend": machine.backend,
                "reason": machine.reason,
            },
            "tools": tools,
            "summary": format!(
                "{}: {} cores, {} GiB RAM, {} GPU(s)",
                tier.name, hardware.cpu.logical_cores, ram_gib, hardware.gpu.count
            ),
        }))
    })();
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

/// Probe the network for reachable services (s51): the named `targets`
/// (a host, `host:port`, CIDR or range) and, when `include_lan`, the
/// detected LAN interfaces (wide subnets clamped to the host's `/24`).
/// A LAN-only probe with no LAN interface answers a valid empty report;
/// a probe with neither targets nor LAN is an error.
pub fn probe_network(targets: Option<&str>, include_lan: bool) -> Result<Value, String> {
    use crate::network_probe::{self, MAX_PROBE_HOSTS, PROBE_CONNECT_TIMEOUT};
    let lan = crate::hardware::detect_lan_interfaces();
    let targets = targets.map(str::trim).filter(|t| !t.is_empty());
    if targets.is_none() && !include_lan {
        return Err(
            "pass targets (a host, host:port, CIDR or range) or enable the LAN scan".to_owned(),
        );
    }
    if targets.is_none() && include_lan && lan.is_empty() {
        return Ok(json!({
            "hosts_scanned": 0,
            "ports_probed": 0,
            "reachable": [],
            "lan_interfaces": [],
            "note": "No non-loopback LAN interfaces detected.",
        }));
    }
    let mut spec = String::new();
    if let Some(t) = targets {
        spec.push_str(t);
    }
    if include_lan {
        if let Some(lan_spec) = network_probe::lan_target_spec(&lan, MAX_PROBE_HOSTS) {
            if !spec.is_empty() {
                spec.push(',');
            }
            spec.push_str(&lan_spec);
        }
    }
    let parsed = network_probe::parse_targets(&spec, MAX_PROBE_HOSTS)?;
    let mut report = network_probe::probe_targets(&parsed, PROBE_CONNECT_TIMEOUT);
    report.lan_interfaces = lan;
    serde_json::to_value(report).map_err(|e| format!("cannot encode the probe report: {e}"))
}

/// One wizard check: its id, label, status (`pass`, `warn` or `fail`),
/// detail and hint.
fn check(id: &str, label: &str, status: &str, detail: String, hint: &str) -> Value {
    json!({
        "id": id,
        "label": label,
        "status": status,
        "detail": detail,
        "hint": hint,
    })
}

/// The readiness check of a project: eight read-only checks over the
/// config, the repo checkout, the git tool, the state root, the inbox,
/// the hardware wizard report, the repo readiness and autonomy. Creates
/// nothing.
pub fn wizard_check(registry: &Path, project: Option<&str>) -> Result<Value, String> {
    let (name, cfg) = resolve(registry, project)?;
    let state_root = &cfg.factory.state_root;
    let config_path = cfg.source_file()?.to_string_lossy().into_owned();
    let mut checks = Vec::new();

    // 1. The config loaded.
    checks.push(check(
        "config",
        "Configuration",
        "pass",
        config_path.clone(),
        "The project's configuration loaded.",
    ));

    // 2. The repo checkout is a git repository.
    let git_hint = "Set [repo] checkout in fabricate.toml to a local git clone.";
    let (status, detail) = match cfg.repo.as_ref().and_then(|r| r.checkout.as_ref()) {
        None => ("fail", "no repo checkout is configured".to_owned()),
        Some(checkout) if !checkout.is_dir() => (
            "fail",
            format!("checkout {} is not a directory", checkout.display()),
        ),
        Some(checkout) if !checkout.join(".git").exists() => (
            "fail",
            format!("checkout {} is not a git repository", checkout.display()),
        ),
        Some(checkout) => ("pass", checkout.to_string_lossy().into_owned()),
    };
    checks.push(check(
        "git_repo",
        "Git repository",
        status,
        detail,
        git_hint,
    ));

    // 3. The git tool is on PATH (or configured).
    let git_program = cfg.tools.git();
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    let (status, detail) = match crate::probe::resolve_program(git_program, &path_var) {
        Some(path) => ("pass", path.to_string_lossy().into_owned()),
        None => ("fail", format!("`{git_program}` was not found on PATH")),
    };
    checks.push(check(
        "git_tool",
        "Git tool",
        status,
        detail,
        "Install git or set [tools] git.",
    ));

    // 4. The state root.
    let (status, detail) = if state_root.is_dir() {
        ("pass", state_root.to_string_lossy().into_owned())
    } else if !state_root.exists() {
        ("warn", "will be created when the factory starts".to_owned())
    } else {
        (
            "fail",
            format!("{} exists but is not a directory", state_root.display()),
        )
    };
    checks.push(check(
        "state_root",
        "State root",
        status,
        detail,
        "Set [factory] state_root to a directory.",
    ));

    // 5. The inbox: rejected events need a look.
    let inbox = crate::inbox::Inbox::attach(state_root);
    let rejected = inbox.rejected_count();
    let pending = inbox.pending().map(|p| p.len()).unwrap_or(0);
    let (status, detail) = if rejected == 0 {
        ("pass", format!("{pending} pending event(s)"))
    } else {
        ("warn", format!("{rejected} rejected event(s)"))
    };
    checks.push(check(
        "inbox",
        "Inbox",
        status,
        detail,
        &format!(
            "Look at the rejected events under {}.",
            state_root.join("inbox").join("rejected").display()
        ),
    ));

    // 6. The hardware wizard report.
    let wizard_hint = format!("Run fabricated --config {config_path} wizard.");
    let (status, detail) = match crate::wizard::WizardReader::new(state_root).get() {
        Ok(Some(rec)) if rec.latest.verdict == crate::wizard::Verdict::Pass => {
            ("pass", "the latest wizard report passed".to_owned())
        }
        Ok(Some(rec)) => (
            "warn",
            if rec.latest.reasons.is_empty() {
                "the latest wizard report failed".to_owned()
            } else {
                rec.latest.reasons.join("; ")
            },
        ),
        Ok(None) => (
            "warn",
            "the hardware wizard has not verified this machine yet".to_owned(),
        ),
        Err(e) => ("warn", format!("the wizard report is unreadable: {e}")),
    };
    checks.push(check(
        "wizard_report",
        "Hardware wizard report",
        status,
        detail,
        &wizard_hint,
    ));

    // 7. The repo readiness.
    let (status, detail) = match crate::readiness::ReadinessReader::new(state_root)
        .get(&crate::readiness::slug(&cfg))
    {
        Ok(Some(rec)) if rec.latest.verdict == crate::readiness::Verdict::Ready => {
            ("pass", "the latest readiness audit was ready".to_owned())
        }
        Ok(Some(rec)) => (
            "warn",
            if rec.latest.reasons.is_empty() {
                "the last readiness audit was not ready".to_owned()
            } else {
                rec.latest.reasons.join("; ")
            },
        ),
        Ok(None) => ("warn", "the repo has not been audited yet".to_owned()),
        Err(e) => ("warn", format!("the readiness record is unreadable: {e}")),
    };
    checks.push(check(
        "readiness",
        "Repo readiness",
        status,
        detail,
        "Run the readiness audit (see docs/readiness.md).",
    ));

    // 8. Autonomy.
    let (status, detail) = match crate::readiness::autonomy(&cfg) {
        crate::readiness::Autonomy::NotRequired => {
            ("pass", "the readiness gate is not required".to_owned())
        }
        crate::readiness::Autonomy::On => ("pass", "autonomy is on".to_owned()),
        crate::readiness::Autonomy::Off { reason } => ("warn", reason),
    };
    checks.push(check(
        "autonomy",
        "Autonomy",
        status,
        detail,
        "Fix the readiness and wizard checks above to turn autonomy on.",
    ));

    let verdict = if checks.iter().any(|c| c["status"] == "fail") {
        "fail"
    } else if checks.iter().any(|c| c["status"] == "warn") {
        "warn"
    } else {
        "pass"
    };
    Ok(json!({
        "project": name,
        "config": config_path,
        "verdict": verdict,
        "checks": checks,
    }))
}

/// Onboard an existing local git repo: validate the name and the repo,
/// create a minimal `fabricate.toml` when the repo has none, and register
/// the project. A dry run writes nothing; a failed real run removes the
/// config this call created.
pub fn onboard_repo(
    registry: &Path,
    name: &str,
    repo_path: &Path,
    state_root: Option<&Path>,
    dry_run: bool,
) -> Result<Value, String> {
    crate::projects::validate_name(name)
        .map_err(|e| format!("project `{name}` has an invalid name: {e}"))?;
    let repo = std::path::absolute(repo_path)
        .map_err(|e| format!("repo path {} is not a directory: {e}", repo_path.display()))?;
    if !repo.is_dir() {
        return Err(format!("repo path {} is not a directory", repo.display()));
    }
    if !repo.join(".git").exists() {
        return Err(format!(
            "repo path {} is not a git repository",
            repo.display()
        ));
    }
    let config = repo.join("fabricate.toml");
    let (config_text, created_config) = if config.exists() {
        Config::load_resolved(&config)
            .map_err(|e| format!("existing {} cannot be loaded: {e}", config.display()))?;
        let text = std::fs::read_to_string(&config)
            .map_err(|e| format!("existing {} cannot be loaded: {e}", config.display()))?;
        (text, false)
    } else {
        let root = state_root
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".fabricate".to_owned());
        let text = format!(
            "# Created by the Fabricate onboarding wizard.\n\
             [factory]\nname = {}\nstate_root = {}\n\n\
             [repo]\nforge = \"github\"\nowner = \"local\"\nname = {}\ncheckout = \".\"\n",
            toml_basic_string(name),
            toml_basic_string(&root),
            toml_basic_string(name)
        );
        Config::from_toml_str(&text)
            .map_err(|e| format!("the generated config is invalid: {e}"))?;
        (text, true)
    };

    // A dry run with no config yet registers a temp copy of the text so
    // the registry part of the result does not name a file that was never
    // meant to exist.
    let temp_file = (created_config && dry_run).then(|| -> Result<std::path::PathBuf, String> {
        let tmp = scratch_dir("fabricate-gui-onboard");
        std::fs::write(&tmp, config_text.as_bytes())
            .map_err(|e| format!("cannot stage the config in {}: {e}", tmp.display()))?;
        Ok(tmp)
    });
    if created_config && !dry_run {
        crate::atomic::write_bytes_atomic(&config, config_text.as_bytes())
            .map_err(|e| format!("cannot write {}: {e}", config.display()))?;
    }
    let temp_file = temp_file.transpose()?;
    let register_config = temp_file.as_ref().unwrap_or(&config);

    // A failed real run removes the config this call created; a staged
    // temp file is removed whether the registration succeeded or not.
    let cleanup = |remove_config: bool| {
        if remove_config {
            let _ = std::fs::remove_file(&config);
        }
        if let Some(tmp) = &temp_file {
            let _ = std::fs::remove_file(tmp);
        }
    };
    let mut registry_result =
        match crate::projects::add_project(registry, name, register_config, dry_run) {
            Ok(v) => v,
            Err(e) => {
                cleanup(created_config && !dry_run);
                return Err(e);
            }
        };
    cleanup(false);
    if temp_file.is_some() {
        registry_result["project"]["config"] = json!(config.to_string_lossy());
    }
    Ok(json!({
        "ok": true,
        "dry_run": dry_run,
        "project": name,
        "repo": repo.to_string_lossy(),
        "config": config.to_string_lossy(),
        "created_config": created_config,
        "config_text": config_text,
        "registry": registry_result,
    }))
}

/// Whether the environment variables a remote needs are currently set
/// and non-empty: always true for `auth_mode none`, `token_env` for
/// `bearer`, and both `token_env` and `basic_user_env` for `basic`.
fn entry_token_set(r: &crate::remotes::RemoteEntry) -> bool {
    let set = |name: &str| std::env::var(name).is_ok_and(|v| !v.is_empty());
    match r.auth_mode {
        crate::remotes::AuthMode::None => true,
        crate::remotes::AuthMode::Bearer => set(&r.token_env),
        crate::remotes::AuthMode::Basic => {
            set(&r.token_env) && r.basic_user_env.as_deref().is_some_and(set)
        }
    }
}

/// One listed remote as JSON: the name, URL, auth mode and the variable
/// names (never the values) plus `token_set`, whether the variables the
/// mode needs are currently set and non-empty, and `private_route`,
/// whether the URL stays on the operator's own network.
fn remote_entry_json(r: &crate::remotes::RemoteEntry) -> Value {
    json!({
        "name": r.name,
        "url": r.url,
        "auth_mode": r.auth_mode,
        "token_env": r.token_env,
        "basic_user_env": r.basic_user_env,
        "token_set": entry_token_set(r),
        "private_route": crate::remotes::is_private_url(&r.url),
    })
}

/// Wraps `remotes::list_remotes`: the registered remotes, with whether
/// each token's environment variable is currently set (never the value).
pub fn list_remotes(registry: &Path) -> Result<Value, String> {
    let path = crate::remotes::remotes_path_for_registry(registry);
    let remotes = crate::remotes::list_remotes(&path)?;
    Ok(json!({
        "path": path.to_string_lossy(),
        "remotes": remotes.iter().map(remote_entry_json).collect::<Vec<_>>(),
    }))
}

/// Wraps `remotes::add_remote`: add a bearer-auth remote to
/// `remotes.toml` beside the registry and return the added entry with
/// the full list.
pub fn add_remote(
    registry: &Path,
    name: &str,
    url: &str,
    token_env: &str,
) -> Result<Value, String> {
    add_remote_with_auth(
        registry,
        name,
        url,
        crate::remotes::AuthMode::Bearer,
        token_env,
        None,
    )
}

/// Wraps `remotes::add_remote_with_auth`: add a remote with an explicit
/// auth mode to `remotes.toml` beside the registry and return the added
/// entry with the full list.
pub fn add_remote_with_auth(
    registry: &Path,
    name: &str,
    url: &str,
    auth_mode: crate::remotes::AuthMode,
    token_env: &str,
    basic_user_env: Option<&str>,
) -> Result<Value, String> {
    let path = crate::remotes::remotes_path_for_registry(registry);
    let entry = crate::remotes::add_remote_with_auth(
        &path,
        name,
        url,
        auth_mode,
        token_env,
        basic_user_env,
    )?;
    let remotes = crate::remotes::list_remotes(&path)?;
    Ok(json!({
        "added": remote_entry_json(&entry),
        "remotes": remotes.iter().map(remote_entry_json).collect::<Vec<_>>(),
    }))
}

/// Wraps `remotes::remove_remote`: remove a remote by name and return the
/// removed entry with the full list.
pub fn remove_remote(registry: &Path, name: &str) -> Result<Value, String> {
    let path = crate::remotes::remotes_path_for_registry(registry);
    let entry = crate::remotes::remove_remote(&path, name)?;
    let remotes = crate::remotes::list_remotes(&path)?;
    Ok(json!({
        "removed": remote_entry_json(&entry),
        "remotes": remotes.iter().map(remote_entry_json).collect::<Vec<_>>(),
    }))
}

/// Wraps `remotes::get_remote` + `remotes::resolve_auth` +
/// `remote_api::call_remote_with_auth`: ping the named remote and
/// report its version. The credentials are read from the environment
/// and never returned.
pub fn test_remote(registry: &Path, name: &str) -> Result<Value, String> {
    let path = crate::remotes::remotes_path_for_registry(registry);
    let entry = crate::remotes::get_remote(&path, name)?;
    let auth = crate::remotes::resolve_auth(&entry)?;
    let ping = crate::remote_api::call_remote_with_auth(&entry.url, &auth, "ping", json!({}))?;
    Ok(json!({
        "ok": true,
        "name": entry.name,
        "url": entry.url,
        "version": ping["version"],
    }))
}

/// Wraps `remotes::get_remote` + `remotes::resolve_auth` +
/// `remote_api::call_remote_with_auth`: call one method on the named
/// remote with `params`. The credentials are read from the environment
/// and never returned.
pub fn remote_call(
    registry: &Path,
    remote: &str,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let path = crate::remotes::remotes_path_for_registry(registry);
    let entry = crate::remotes::get_remote(&path, remote)?;
    let auth = crate::remotes::resolve_auth(&entry)?;
    crate::remote_api::call_remote_with_auth(&entry.url, &auth, method, params)
}

/// Test a remote that is not registered yet: validate the URL and the
/// credential variable names, resolve the credentials from the
/// environment, ping the URL, and report its version. Nothing is
/// written to `remotes.toml`.
pub fn test_remote_draft(
    url: &str,
    auth_mode: crate::remotes::AuthMode,
    token_env: &str,
    basic_user_env: Option<&str>,
) -> Result<Value, String> {
    let url = crate::remotes::validate_url(url).map_err(|e| format!("invalid url: {e}"))?;
    if auth_mode != crate::remotes::AuthMode::None {
        crate::remotes::validate_token_env(token_env)
            .map_err(|e| format!("invalid token_env: {e}"))?;
    }
    if auth_mode == crate::remotes::AuthMode::Basic {
        let user_env =
            basic_user_env.ok_or_else(|| "auth_mode basic requires a basic_user_env".to_owned())?;
        crate::remotes::validate_token_env(user_env)
            .map_err(|e| format!("invalid basic_user_env: {e}"))?;
    }
    let entry = crate::remotes::RemoteEntry {
        name: "draft".to_owned(),
        url: url.clone(),
        token_env: token_env.to_owned(),
        auth_mode,
        basic_user_env: basic_user_env.map(str::to_owned),
    };
    let auth = crate::remotes::resolve_auth(&entry)?;
    let ping = crate::remote_api::call_remote_with_auth(&url, &auth, "ping", json!({}))?;
    Ok(json!({
        "ok": true,
        "url": url,
        "version": ping["version"],
        "private_route": crate::remotes::is_private_url(&url),
    }))
}
