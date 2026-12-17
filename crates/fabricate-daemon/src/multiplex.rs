//! `--all-projects run`: every registered project in one daemon process.
//!
//! Reuses the single-project machinery: each project gets a `Dispatcher`
//! (so each holds its own writer lock), one `notify` watcher watches every
//! project's `inbox/events/` plus the registry's parent directory, and each
//! event file is handed to the dispatcher whose events dir it lives in.
//! When the registry file changes, the daemon re-reads it and adds, removes
//! or keeps projects without a restart. Event-driven: it blocks on the
//! watcher channel, no timers or polling.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use fabricate_core::config::Config;
use fabricate_core::dispatcher::{Dispatcher, Outcome};
use fabricate_core::inbox::Inbox;
use notify::{EventKind, RecursiveMode, Watcher};
use serde_json::{json, Value};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// One registered project: its name and the path of its factory config.
pub struct Project {
    pub name: String,
    pub config: PathBuf,
}

/// The registry's path and its projects, in registry order. A missing or
/// empty registry is an error naming the registry path.
pub fn registered_projects() -> Result<(PathBuf, Vec<Project>), String> {
    let path = fabricate_core::projects::registry_path_from_env()?;
    let reg = fabricate_core::projects::load_checked(&path).map_err(|e| e.to_string())?;
    if reg.projects.is_empty() {
        return Err(format!("no projects registered in {}", path.display()));
    }
    Ok((
        path,
        reg.projects
            .into_iter()
            .map(|p| Project {
                name: p.name,
                config: p.config,
            })
            .collect(),
    ))
}

/// Refuse two projects whose state roots point at the same directory.
/// Roots that cannot be canonicalized (not there yet) are compared as
/// given.
pub fn check_distinct_state_roots(roots: &[(String, PathBuf)]) -> Result<(), String> {
    let canon: Vec<(String, PathBuf)> = roots
        .iter()
        .map(|(name, root)| {
            (
                name.clone(),
                root.canonicalize().unwrap_or_else(|_| root.clone()),
            )
        })
        .collect();
    for i in 0..canon.len() {
        for j in (i + 1)..canon.len() {
            if canon[i].1 == canon[j].1 {
                return Err(format!(
                    "projects {} and {} share the state root {}",
                    canon[i].0,
                    canon[j].0,
                    canon[i].1.display()
                ));
            }
        }
    }
    Ok(())
}

/// The directory containing `p`, canonicalized: an empty parent (a bare
/// file name) is the current directory. Canonicalizing makes the watched
/// directory compare equal to the paths a watcher reports for it (a
/// watch of "." reports paths like `/dir/./file`).
fn containing_dir(p: &Path) -> PathBuf {
    let dir = match p.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    dir.canonicalize().unwrap_or(dir)
}

/// `p` is the registry file or one of its temp files in the same
/// directory, compared by file name within the parent dir. A temp file is
/// any name that starts with `.<file_name>.` and ends with `.tmp` (the
/// writers use `.<file>.<pid>.<n>.tmp`, unique per process and call); the
/// lock file `.<file>.lock` is not a temp file.
fn is_registry_path(p: &Path, registry: &Path) -> bool {
    let Some(file_name) = registry.file_name() else {
        return false;
    };
    let Some(name) = p.file_name() else {
        return false;
    };
    let name = name.to_string_lossy();
    let is_temp =
        name.starts_with(&format!(".{}.", file_name.to_string_lossy())) && name.ends_with(".tmp");
    containing_dir(p) == containing_dir(registry)
        && (name.as_ref() == file_name.to_string_lossy().as_ref() || is_temp)
}

/// A filesystem event that touches the registry: a Create, Modify or
/// Remove of the registry file or its temp file (a deletion leaves an
/// empty registry).
fn is_registry_event(ev: &notify::Event, registry: &Path) -> bool {
    matches!(
        ev.kind,
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
    ) && ev.paths.iter().any(|p| is_registry_path(p, registry))
}

/// The per-project startup sequence, shared by startup and reload: probe
/// the machine, reconcile, drain the backlog, and report the "probed",
/// drain-outcome and "ready" lines tagged with the project.
fn start_project(
    name: &str,
    cfg: &Config,
    d: &mut Dispatcher,
    report: &mut impl FnMut(Value) -> Res<()>,
    outcome: &mut impl FnMut(&str, &Outcome) -> Res<()>,
) -> Res<()> {
    let profile = d.record_machine_profile()?;
    report(json!({
        "status": "probed", "project": name, "backend": profile.backend,
        "reason": profile.reason, "git_version": profile.git_version
    }))?;
    d.reconcile()?;
    for o in d.drain()? {
        outcome(name, &o)?;
    }
    report(json!({
        "status": "ready", "project": name, "factory": cfg.factory.name,
        "watching": d.inbox().events_dir()
    }))?;
    Ok(())
}

/// Re-read the registry and bring the running projects in line with it.
/// Removals (gone from the registry, or repointed to a new config path)
/// go first, so a freed state root can be reused by an added project;
/// then additions are loaded, checked against the active state roots,
/// opened and started, in registry order. A failed reload reports it and
/// keeps everything running; a failed addition reports it and skips the
/// project. Nothing changed, nothing reported.
fn reload_registry<W: Watcher>(
    registry: &Path,
    open: &mut Vec<(String, PathBuf, Dispatcher)>,
    watcher: &mut W,
    start: &mut impl FnMut(&Config) -> Res<Dispatcher>,
    report: &mut impl FnMut(Value) -> Res<()>,
    outcome: &mut impl FnMut(&str, &Outcome) -> Res<()>,
) -> Res<()> {
    let reg = match fabricate_core::projects::load_checked(registry) {
        Ok(reg) => reg,
        Err(e) => {
            report(json!({ "status": "registry_reload_failed", "error": e.to_string() }))?;
            return Ok(());
        }
    };

    // Removals first: gone from the registry, or repointed to a config.
    let mut i = 0;
    while i < open.len() {
        let entry = reg.projects.iter().find(|p| p.name == open[i].0);
        if entry.is_none() || entry.unwrap().config != open[i].1 {
            let (name, _, d) = open.remove(i);
            let _ = watcher.unwatch(&d.inbox().events_dir());
            report(json!({ "status": "project_removed", "project": name }))?;
            // `d` is dropped here, releasing its writer lock.
        } else {
            i += 1;
        }
    }

    // Additions, in registry order.
    for p in &reg.projects {
        if open.iter().any(|(name, _, _)| *name == p.name) {
            continue;
        }
        let cfg = match Config::load_resolved(&p.config) {
            Ok(cfg) => cfg,
            Err(e) => {
                report(json!({
                    "status": "project_add_failed", "project": p.name,
                    "error": e.to_string()
                }))?;
                continue;
            }
        };
        // The new root must be distinct from every active one.
        let mut roots: Vec<(String, PathBuf)> = open
            .iter()
            .map(|(name, _, d)| (name.clone(), d.config().factory.state_root.clone()))
            .collect();
        roots.push((p.name.clone(), cfg.factory.state_root.clone()));
        if let Err(e) = check_distinct_state_roots(&roots) {
            report(json!({
                "status": "project_add_failed", "project": p.name, "error": e
            }))?;
            continue;
        }
        let mut d = match start(&cfg) {
            Ok(d) => d,
            Err(e) => {
                report(json!({
                    "status": "project_add_failed", "project": p.name,
                    "error": e.to_string()
                }))?;
                continue;
            }
        };
        let events_dir = d.inbox().events_dir();
        if watcher
            .watch(&events_dir, RecursiveMode::NonRecursive)
            .is_err()
        {
            report(json!({
                "status": "project_add_failed", "project": p.name,
                "error": format!("cannot watch {}", events_dir.display())
            }))?;
            // `d` is dropped here, releasing its writer lock.
            continue;
        }
        if let Err(e) = start_project(&p.name, &cfg, &mut d, report, outcome) {
            // No stale watch for a project that never started.
            let _ = watcher.unwatch(&events_dir);
            report(json!({
                "status": "project_add_failed", "project": p.name,
                "error": e.to_string()
            }))?;
            continue;
        }
        open.push((p.name.clone(), p.config.clone(), d));
        report(json!({ "status": "project_added", "project": p.name }))?;
    }
    Ok(())
}

/// Open every project, arm one watcher for all of their event dirs and the
/// registry's parent directory, start each (profile, reconcile, drain) in
/// registry order, then block on the watcher channel until it closes. A
/// registry change re-reads the file and adjusts the running projects;
/// otherwise each event file is handed to the dispatcher whose events dir
/// it lives in. `start` opens a dispatcher (the caller passes
/// `Dispatcher::open`), `handle` dispatches one event file of the named
/// project, `report` prints an already-built status line, and `outcome`
/// prints one drain or handled outcome of the named project.
pub fn run_all(
    registry: &Path,
    projects: Vec<Project>,
    mut start: impl FnMut(&Config) -> Res<Dispatcher>,
    mut handle: impl FnMut(&str, &mut Dispatcher, &Path) -> Res<()>,
    mut report: impl FnMut(Value) -> Res<()>,
    mut outcome: impl FnMut(&str, &Outcome) -> Res<()>,
) -> Res<()> {
    // Load every config before opening anything.
    let mut loaded: Vec<(String, PathBuf, Config)> = Vec::with_capacity(projects.len());
    for p in &projects {
        let cfg =
            Config::load_resolved(&p.config).map_err(|e| format!("project {}: {e}", p.name))?;
        loaded.push((p.name.clone(), p.config.clone(), cfg));
    }

    // Two projects must never write the same state.
    let roots: Vec<(String, PathBuf)> = loaded
        .iter()
        .map(|(name, _, cfg)| (name.clone(), cfg.factory.state_root.clone()))
        .collect();
    check_distinct_state_roots(&roots)?;

    // Open every dispatcher; a failure drops the ones already open,
    // releasing their writer locks.
    let mut open: Vec<(String, PathBuf, Dispatcher)> = Vec::with_capacity(loaded.len());
    for (name, config, cfg) in &loaded {
        let d = start(cfg).map_err(|e| format!("project {name}: {e}"))?;
        open.push((name.clone(), config.clone(), d));
    }

    // Arm the one watcher before draining, so nothing lands in the gap.
    // The registry's directory is watched too: edits write a temp file
    // next to the registry and rename it over, so the directory is what
    // catches them. A bare registry file name is watched in the current
    // directory. A missing directory means a missing registry, which is
    // not a startup failure: just skip watching it.
    let (tx, rx) = mpsc::channel::<notify::Result<notify::Event>>();
    let mut watcher = notify::recommended_watcher(tx)?;
    for (_, _, d) in &open {
        watcher.watch(&d.inbox().events_dir(), RecursiveMode::NonRecursive)?;
    }
    let reg_dir = containing_dir(registry);
    if reg_dir.is_dir() {
        watcher.watch(&reg_dir, RecursiveMode::NonRecursive)?;
    }

    // Start each project, in registry order.
    for ((name, _, cfg), (_, _, d)) in loaded.iter().zip(open.iter_mut()) {
        start_project(name, cfg, d, &mut report, &mut outcome)?;
    }
    report(json!({
        "status": "ready",
        "projects": loaded.iter().map(|(name, _, _)| name.as_str()).collect::<Vec<_>>()
    }))?;

    // Block on the next filesystem event. No timeouts, no polling.
    for res in rx {
        let ev = match res {
            Ok(ev) => ev,
            Err(e) => {
                eprintln!("fabricated: watch error: {e}");
                continue;
            }
        };
        if is_registry_event(&ev, registry) {
            // The registry changed: re-read it and adjust the projects.
            reload_registry(
                registry,
                &mut open,
                &mut watcher,
                &mut start,
                &mut report,
                &mut outcome,
            )?;
            continue;
        }
        if !matches!(ev.kind, EventKind::Create(_) | EventKind::Modify(_)) {
            continue;
        }
        for path in ev.paths.iter().filter(|p| Inbox::is_event_file(p)) {
            // The registry's temp file is not an event file.
            if is_registry_path(path, registry) {
                continue;
            }
            // The project whose events dir the file lives in; a file
            // outside every project's dir is not ours.
            if let Some((name, _, d)) = open
                .iter_mut()
                .find(|(_, _, d)| path.parent() == Some(d.inbox().events_dir().as_path()))
            {
                handle(name, d, path)?;
            }
        }
    }
    // The channel closed: drop releases the writer locks.
    Ok(())
}
