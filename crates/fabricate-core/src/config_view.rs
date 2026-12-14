//! The factory's configuration as one read-only JSON object (s22).
//!
//! Built from the loaded [`Config`] only: effective values through the
//! existing accessors. Never includes any secret value: the `[secrets]`
//! table holds env var names and file paths, and `webhook.secret` and
//! `merge.token` name `[secrets.*]` entries — none of those names, env
//! vars or paths appear here, only booleans and a count (docs/RULES.md §8).

use std::path::Path;

use serde_json::{json, Value};

use crate::config::{Config, RepoConfig};

/// The repo shape shared by the config view and the project status:
/// null when `[repo]` is absent, else
/// `{"forge","owner","name","full_name"}`.
pub(crate) fn repo_value(repo: &Option<RepoConfig>) -> Value {
    match repo {
        None => Value::Null,
        Some(r) => json!({
            "forge": r.forge,
            "owner": r.owner,
            "name": r.name,
            "full_name": format!("{}/{}", r.owner, r.name),
        }),
    }
}

/// An optional string as JSON: the string, or null.
fn opt(s: Option<&str>) -> Value {
    s.map(Value::from).unwrap_or(Value::Null)
}

/// An optional path as a JSON string, or null.
fn opt_path(p: Option<&Path>) -> Value {
    p.map(|p| p.to_string_lossy().into_owned())
        .map(Value::from)
        .unwrap_or(Value::Null)
}

/// A serializable value as JSON, or null when it cannot be serialized.
fn ser<T: serde::Serialize>(v: T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

/// The factory's configuration: every setting a person or a model needs
/// to understand the factory, with no secret values.
pub fn config_view(cfg: &Config) -> Value {
    let mut repo = repo_value(&cfg.repo);
    if let Some(r) = &cfg.repo {
        if let Some(obj) = repo.as_object_mut() {
            obj.insert("checkout".into(), opt_path(r.checkout.as_deref()));
        }
    }
    let lanes: Vec<Value> = cfg
        .lanes
        .iter()
        .map(|l| {
            json!({
                "name": l.name,
                "slots": l.slots,
                "stage": l.stage.map(ser).unwrap_or(Value::Null),
            })
        })
        .collect();
    let routes: Vec<Value> = cfg
        .routes
        .iter()
        .map(|r| json!({ "kind": r.kind, "lane": r.lane }))
        .collect();
    let plugins: Vec<Value> = cfg
        .plugins
        .iter()
        .map(|p| {
            json!({
                "name": p.name,
                "kind": p.kind,
                "source": p.source,
                "version": opt(p.version.as_deref()),
                "enabled": p.enabled,
            })
        })
        .collect();
    let checks: Vec<Value> = cfg
        .gates
        .checks()
        .iter()
        .map(|c| {
            json!({
                "name": c.name(),
                "kind": ser(c.kind),
                "command": c.command,
                "report": opt(c.report.as_deref()),
                "min_percent": c.min_percent(),
                "max_files": c.max_files(),
                "max_code_files": c.max_code_files(),
                "deny": c.deny,
            })
        })
        .collect();
    let limits = cfg.specs.limits();
    json!({
        "factory": { "name": cfg.factory.name, "state_root": cfg.factory.state_root },
        "repo": repo,
        "paths": {
            "state_root": cfg.factory.state_root,
            "worktrees_root": cfg.worktrees_root(),
            "specs_dir": cfg.specs.dir(),
            "plans_dir": cfg.specs.plans_dir(),
        },
        "workers": {
            "lanes": lanes,
            "routes": routes,
            "watchdog": {
                "max_active_secs": cfg.watchdog.max_active_secs(),
                "pending_grace_secs": cfg.watchdog.pending_grace_secs(),
            },
        },
        "plugins": plugins,
        "coders": {
            "coder": {
                "command": cfg.coder.command,
                "test": cfg.coder.test,
                "max_attempts": cfg.coder.max_attempts(),
            },
            "planner": {
                "command": cfg.planner.command,
                "max_attempts": cfg.planner.max_attempts(),
            },
            "plan_writer": {
                "command": cfg.plan_writer.command,
                "max_attempts": cfg.plan_writer.max_attempts(),
                "author": cfg.plan_writer.author(),
            },
            "grill": {
                "reviewer": cfg.grill.reviewer,
                "reviewer_name": opt(cfg.grill.reviewer_name.as_deref()),
                "max_rounds": cfg.grill.max_rounds(),
                "max_prompt_tokens": cfg.grill.max_prompt_tokens(),
            },
        },
        "ci": {
            "checks": checks,
            "max_failures": cfg.gates.max_failures(),
            "base": opt(cfg.gates.base.as_deref()),
            "readiness": {
                "require_ready": cfg.readiness.require_ready(),
                "require_lint": cfg.readiness.require_lint(),
                "language": opt(cfg.readiness.language.as_deref()),
                "build": cfg.readiness.build,
                "test": cfg.readiness.test,
                "lint": cfg.readiness.lint,
                "smoke": cfg.readiness.smoke,
                "max_probes": cfg.readiness.max_probes(),
                "min_caught_percent": cfg.readiness.min_caught_percent(),
            },
            "hooks": {
                "briefing": cfg.hooks.briefing,
                "end_of_task": cfg.hooks.end_of_task,
            },
            "merge": {
                "remote": cfg.merge.remote(),
                "base": cfg.merge.base(),
                "token_configured": cfg.merge.token.is_some(),
                "author_name": opt(cfg.merge.author_name.as_deref()),
                "author_email": opt(cfg.merge.author_email.as_deref()),
            },
        },
        "system1": {
            "adapter": cfg.system1.adapter(),
            "command": cfg.system1.command,
            "hold_paths": cfg.system1.hold_paths,
            "hold_over_lines": cfg.system1.hold_over_lines(),
            "on_error_fails": cfg.system1.on_error_fails(),
        },
        "specs": {
            "limits": {
                "max_code_files": limits.max_code_files,
                "max_listed_files": limits.max_listed_files,
                "max_wiring_code_files": limits.max_wiring_code_files,
                "max_wiring_listed_files": limits.max_wiring_listed_files,
            },
        },
        "webhook": {
            "listen": cfg.webhook.listen(),
            "path": cfg.webhook.path(),
            "read_timeout_ms": cfg.webhook.read_timeout().as_millis() as u64,
            "seen_limit": cfg.webhook.seen_limit(),
            "secret_configured": cfg.webhook.secret.is_some(),
        },
        "plant_manager": {
            "post_decisions": cfg.plant_manager.post_decisions,
            "template": opt_path(cfg.plant_manager.template.as_deref()),
        },
        "secrets": { "count": cfg.secrets.len() },
    })
}
