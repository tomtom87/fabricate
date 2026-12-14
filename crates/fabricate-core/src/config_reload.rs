//! Hot config reload (s28): re-read `fabricate.toml` through the same
//! loader and validation as at start. The restart-only settings — the ones
//! the webhook listener, the control socket and the MCP server read only at
//! start — keep their current values and are reported as pending_restart,
//! so a restart applies exactly what is listed.

use crate::config::Config;
use crate::config_edit::view_value;
use crate::config_view;

/// The restart-only settings, as view-key prefixes: the webhook listener,
/// the control socket and the MCP server read these only at start, so a
/// running daemon cannot apply them. Everything else is hot.
pub const RESTART_KEYS: &[&str] = &[
    "factory.state_root",
    "webhook.",
    "plant_manager.",
    "repo.forge",
    "repo.owner",
    "repo.name",
];

/// The concrete view keys the prefix table covers, sorted.
const RESTART_VIEW_KEYS: &[&str] = &[
    "factory.state_root",
    "plant_manager.post_decisions",
    "plant_manager.template",
    "repo.forge",
    "repo.name",
    "repo.owner",
    "webhook.listen",
    "webhook.path",
    "webhook.read_timeout_ms",
    "webhook.seen_limit",
];

/// Whether a `get_config` view key is restart-only: the running daemon
/// keeps its current value for it, a restart applies the file's.
pub fn requires_restart(key: &str) -> bool {
    RESTART_KEYS.iter().any(|prefix| key.starts_with(prefix))
}

/// A reloaded config: the restart-only settings kept at their current
/// values, and the view keys a restart would apply, sorted.
#[derive(Debug)]
pub struct Reloaded {
    pub config: Config,
    pub pending_restart: Vec<String>,
}

/// Re-read the file `current` was loaded from and validate it through the
/// loader. A changed restart-only setting keeps its current value and is
/// listed in `pending_restart`; everything else is applied. An invalid or
/// unreadable file is an error and `current` is left untouched.
pub fn reload(current: &Config) -> Result<Reloaded, String> {
    let path = current.source_path.clone().ok_or_else(|| {
        "config file path unknown: the config was not loaded from a file, so it cannot be reloaded"
            .to_owned()
    })?;
    let mut next = Config::load_resolved(&path).map_err(|e| e.to_string())?;
    let before = config_view::config_view(current);
    let after = config_view::config_view(&next);
    let mut pending_restart: Vec<String> = Vec::new();
    for key in RESTART_VIEW_KEYS {
        if view_value(&before, key) != view_value(&after, key) {
            keep_current(&mut next, key, current);
            pending_restart.push(key.to_string());
        }
    }
    // `webhook.secret` is not in the view (no secret material): compare
    // the reference name and keep the current one.
    if next.webhook.secret != current.webhook.secret {
        next.webhook.secret = current.webhook.secret.clone();
        pending_restart.push("webhook.secret".to_owned());
    }
    pending_restart.sort();
    Ok(Reloaded {
        config: next,
        pending_restart,
    })
}

/// Restore the current value of a changed restart-only setting.
fn keep_current(next: &mut Config, key: &str, current: &Config) {
    match key {
        "factory.state_root" => next.factory.state_root = current.factory.state_root.clone(),
        "webhook.listen" => next.webhook.listen = current.webhook.listen.clone(),
        "webhook.path" => next.webhook.path = current.webhook.path.clone(),
        "webhook.read_timeout_ms" => next.webhook.read_timeout_ms = current.webhook.read_timeout_ms,
        "webhook.seen_limit" => next.webhook.seen_limit = current.webhook.seen_limit,
        "plant_manager.post_decisions" => {
            next.plant_manager.post_decisions = current.plant_manager.post_decisions
        }
        "plant_manager.template" => {
            next.plant_manager.template = current.plant_manager.template.clone()
        }
        "repo.forge" | "repo.owner" | "repo.name" => keep_repo_field(next, key, current),
        _ => {}
    }
}

/// One field of `[repo]`; when the section itself appeared or disappeared,
/// the whole section is kept as it is now.
fn keep_repo_field(next: &mut Config, key: &str, current: &Config) {
    match (current.repo.as_ref(), next.repo.as_mut()) {
        (Some(cur), Some(nxt)) => match key {
            "repo.forge" => nxt.forge = cur.forge.clone(),
            "repo.owner" => nxt.owner = cur.owner.clone(),
            _ => nxt.name = cur.name.clone(),
        },
        _ => next.repo = current.repo.clone(),
    }
}
