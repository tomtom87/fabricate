//! The project's status as one read-only JSON object (s22): the
//! factory's version, its repo, the tracked tickets, the gate pass rate
//! and everything that is waiting on a human.
//!
//! Reuses [`ticket_view::list`] and [`metrics::collect`]; it takes no
//! lock and writes nothing.

use serde_json::{json, Value};

use crate::config::Config;
use crate::inbox::Inbox;
use crate::metrics;

/// One open ticket's flags, classified once: the counts and the
/// attention list both derive from it.
struct Flags {
    in_progress: bool,
    held_gate: bool,
    escalated: bool,
    awaiting_pm: bool,
}

/// Classify one open ticket's list entry: which of the four flags hold.
fn classify(t: &Value) -> Flags {
    let status = t["status"].as_str().unwrap_or("");
    Flags {
        in_progress: t["active"].as_array().is_some_and(|a| !a.is_empty()),
        held_gate: t["gate"] == json!("held"),
        escalated: t["gate"] == json!("escalated") || status.ends_with(".escalated"),
        awaiting_pm: t["pm"] == json!("awaiting"),
    }
}

/// The project's status: the version, the repo, the ticket counts, the
/// gate pass rate and the open-questions list (everything waiting on a
/// human), in ticket order.
pub fn project_status(cfg: &Config) -> Result<Value, String> {
    let list = crate::ticket_view::list(cfg)?;
    let inbox = Inbox::open(&cfg.factory.state_root).map_err(|e| e.to_string())?;
    let m = metrics::collect(&inbox, None).map_err(|e| e.to_string())?;

    let total = list.len() as u64;
    let open: Vec<&Value> = list.iter().filter(|t| t["open"] == json!(true)).collect();
    let mut items = Vec::new();
    let mut attention = Vec::new();
    let (mut in_progress, mut held_gates, mut escalated, mut awaiting_pm) = (0u64, 0, 0, 0);
    for t in &open {
        let f = classify(t);
        if f.in_progress {
            in_progress += 1;
        }
        if f.held_gate {
            held_gates += 1;
        }
        if f.escalated {
            escalated += 1;
        }
        if f.awaiting_pm {
            awaiting_pm += 1;
        }
        items.push(json!({
            "ticket": t["ticket"],
            "title": t["title"],
            "stage": t["stage"],
            "status": t["status"],
            "gate": t["gate"],
            "pm": t["pm"],
            "pr": t["pr"],
            "in_progress": f.in_progress,
        }));
        let ticket = t["ticket"].clone();
        let title = t["title"].clone();
        if f.awaiting_pm {
            attention.push(json!({
                "ticket": ticket,
                "title": title,
                "kind": "awaiting_pm",
                "reason": "plant manager decision pending",
            }));
        }
        if f.held_gate {
            attention.push(json!({
                "ticket": ticket,
                "title": title,
                "kind": "held_gate",
                "reason": "gate held, waiting for a pass/fail resolve",
            }));
        }
        if f.escalated {
            let reason = t["status"]
                .as_str()
                .filter(|s| s.ends_with(".escalated"))
                .map(|s| format!("escalated: {s}"))
                .unwrap_or_else(|| "escalated: gate".to_owned());
            attention.push(json!({
                "ticket": ticket,
                "title": title,
                "kind": "escalated",
                "reason": reason,
            }));
        }
    }

    let (passed, failed) = (m.gate.passed, m.gate.failed);
    let pass_rate = match (passed * 100).checked_div(passed + failed) {
        Some(rate) => json!(rate),
        None => Value::Null,
    };
    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "factory": cfg.factory.name,
        "repo": crate::config_view::repo_value(&cfg.repo),
        "tickets": {
            "total": total,
            "open": open.len() as u64,
            "closed": total - open.len() as u64,
            "in_progress": in_progress,
            "held_gates": held_gates,
            "escalated": escalated,
            "awaiting_pm": awaiting_pm,
            "items": items,
        },
        "gates": {
            "passed": passed,
            "failed": failed,
            "pass_rate_percent": pass_rate,
        },
        "code": {
            "done": m.code.done,
            "failed": m.code.failed,
            "rejected": m.code.rejected,
            "escalated": m.code.escalated,
        },
        "attention": attention,
    }))
}
