//! `--all-projects run`: every registered project in one daemon process.
//!
//! Reuses the single-project machinery: each project gets a `Dispatcher`
//! (so each holds its own writer lock), one `notify` watcher watches every
//! project's `inbox/events/`, and each event file is handed to the
//! dispatcher whose events dir it lives in. Event-driven: it blocks on the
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

/// The registry's projects, in registry order. An empty registry is an
/// error naming the registry path.
pub fn registered_projects() -> Result<Vec<Project>, String> {
    let path = fabricate_core::projects::registry_path_from_env()?;
    let reg = fabricate_core::projects::load_checked(&path).map_err(|e| e.to_string())?;
    if reg.projects.is_empty() {
        return Err(format!("no projects registered in {}", path.display()));
    }
    Ok(reg
        .projects
        .into_iter()
        .map(|p| Project {
            name: p.name,
            config: p.config,
        })
        .collect())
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

/// Open every project, arm one watcher for all of their event dirs, start
/// each (profile, reconcile, drain) in registry order, then block on the
/// watcher channel until it closes. `start` opens a dispatcher (the caller
/// passes `Dispatcher::open`), `handle` dispatches one event file of the
/// named project, `report` prints an already-built status line, and
/// `outcome` prints one drain or handled outcome of the named project.
pub fn run_all(
    projects: Vec<Project>,
    mut start: impl FnMut(&Config) -> Res<Dispatcher>,
    mut handle: impl FnMut(&str, &mut Dispatcher, &Path) -> Res<()>,
    mut report: impl FnMut(Value) -> Res<()>,
    mut outcome: impl FnMut(&str, &Outcome) -> Res<()>,
) -> Res<()> {
    // Load every config before opening anything.
    let mut loaded: Vec<(String, Config)> = Vec::with_capacity(projects.len());
    for p in &projects {
        let cfg =
            Config::load_resolved(&p.config).map_err(|e| format!("project {}: {e}", p.name))?;
        loaded.push((p.name.clone(), cfg));
    }

    // Two projects must never write the same state.
    let roots: Vec<(String, PathBuf)> = loaded
        .iter()
        .map(|(name, cfg)| (name.clone(), cfg.factory.state_root.clone()))
        .collect();
    check_distinct_state_roots(&roots)?;

    // Open every dispatcher; a failure drops the ones already open,
    // releasing their writer locks.
    let mut open: Vec<(String, Dispatcher)> = Vec::with_capacity(loaded.len());
    for (name, cfg) in &loaded {
        let d = start(cfg).map_err(|e| format!("project {name}: {e}"))?;
        open.push((name.clone(), d));
    }

    // Arm the one watcher before draining, so nothing lands in the gap.
    let (tx, rx) = mpsc::channel::<notify::Result<notify::Event>>();
    let mut watcher = notify::recommended_watcher(tx)?;
    for (_, d) in &open {
        watcher.watch(&d.inbox().events_dir(), RecursiveMode::NonRecursive)?;
    }

    // Start each project, in registry order.
    for ((name, cfg), (_, d)) in loaded.iter().zip(open.iter_mut()) {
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
    }
    report(json!({
        "status": "ready",
        "projects": loaded.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>()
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
        if !matches!(ev.kind, EventKind::Create(_) | EventKind::Modify(_)) {
            continue;
        }
        for path in ev.paths.iter().filter(|p| Inbox::is_event_file(p)) {
            // The project whose events dir the file lives in; a file
            // outside every project's dir is not ours.
            if let Some((name, d)) = open
                .iter_mut()
                .find(|(_, d)| path.parent() == Some(d.inbox().events_dir().as_path()))
            {
                handle(name, d, path)?;
            }
        }
    }
    // The channel closed: drop releases the writer locks.
    Ok(())
}
