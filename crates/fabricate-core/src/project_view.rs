//! The project's status as one read-only JSON object (s22, s24): the
//! factory's version, its repo, the tracked tickets, the gate pass rate,
//! everything that is waiting on a human, the stage timings with an ETA,
//! the failing gate checks and the open bugs.
//!
//! Reuses [`ticket_view::list`], [`metrics::summarize`],
//! [`crate::timing::timing`], [`GateReader::list`] and the inbox audit
//! trail; it takes no lock and writes nothing.

use serde_json::{json, Value};

use crate::config::Config;
use crate::gate::{CheckStatus, GateReader};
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
/// gate pass rate, the open-questions list (everything waiting on a
/// human), the stage timings with an ETA, the failing gate checks and
/// the open bugs, in ticket order.
pub fn project_status(cfg: &Config) -> Result<Value, String> {
    let list = crate::ticket_view::list(cfg)?;
    let inbox = Inbox::open(&cfg.factory.state_root).map_err(|e| e.to_string())?;
    // The history once: the metrics and the timings both derive from it.
    let history = inbox.history().map_err(|e| e.to_string())?;
    let m = metrics::summarize(&history, inbox.rejected_count() as u64, None);

    let total = list.len() as u64;
    let open: Vec<Value> = list
        .iter()
        .filter(|t| t["open"] == json!(true))
        .cloned()
        .collect();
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

    // The failing checks: for each open ticket with a gate record, the
    // failing checks of its latest report, in open-ticket then report
    // order.
    let gates = GateReader::new(&cfg.factory.state_root)
        .list()
        .map_err(|e| e.to_string())?;
    let mut failing_checks = Vec::new();
    for t in &open {
        let ticket = t["ticket"].as_str().unwrap_or("");
        let Some(rec) = gates.iter().find(|g| g.ticket == ticket) else {
            continue;
        };
        let Some(report) = rec.latest() else {
            continue;
        };
        for c in &report.checks {
            if c.status == CheckStatus::Fail {
                failing_checks.push(json!({
                    "ticket": t["ticket"],
                    "title": t["title"],
                    "check": c.name,
                    "reason": c.reason,
                }));
            }
        }
    }

    // The open bugs: the open forge tickets (GH-<n>) whose issue file is
    // labelled "bug", case-insensitively.
    let issues = cfg.factory.state_root.join("issues");
    let mut bugs = Vec::new();
    for t in &open {
        let Some(number) = t["ticket"]
            .as_str()
            .and_then(|n| n.strip_prefix("GH-"))
            .and_then(|n| n.parse::<u64>().ok())
        else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(issues.join(format!("{number}.md"))) else {
            continue;
        };
        let Some(labels) = text
            .lines()
            .find_map(|l| l.strip_prefix("Labels: "))
            .map(|l| {
                l.split(", ")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
        else {
            continue;
        };
        if labels.iter().any(|l| l.eq_ignore_ascii_case("bug")) {
            bugs.push(json!({
                "ticket": t["ticket"],
                "title": t["title"],
                "labels": labels,
            }));
        }
    }

    // The open questions: the attention entries awaiting a person, the
    // list built once above, filtered.
    let open_questions: Vec<Value> = attention
        .iter()
        .filter(|a| a["kind"] == json!("awaiting_pm") || a["kind"] == json!("held_gate"))
        .cloned()
        .collect();

    // The "now" of the timings: the latest event in the history, so no
    // clock is read.
    let now_ms = history.iter().map(|e| e.emitted_at_ms).max().unwrap_or(0);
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
        "timing": crate::timing::timing(&history, &open, now_ms),
        "failing_checks": failing_checks,
        "bugs": { "open": bugs.len(), "items": bugs },
        "open_questions": open_questions,
        "coverage": crate::coverage::coverage(&gates, &history, &open, &cfg.gates.checks()),
    }))
}
