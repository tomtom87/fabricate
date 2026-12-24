//! The project's status as one read-only JSON object (s22, s24): the
//! factory's version, its repo, the tracked tickets, the gate pass rate,
//! everything that is waiting on a human, the stage timings with an ETA,
//! the failing gate checks, the open bugs and the merge-train queue with
//! the last deploy result.
//!
//! Reuses [`ticket_view::list`], [`metrics::summarize`],
//! [`crate::timing::timing`], [`GateReader::list`] and the inbox audit
//! trail; it takes no lock and writes nothing.

use std::path::Path;
use std::time::SystemTime;

use serde_json::{json, Value};

use crate::config::Config;
use crate::event::Event;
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
/// human), the stage timings with an ETA, the failing gate checks, the
/// open bugs and the merge-train queue with the last deploy result, in
/// ticket order.
pub fn project_status(cfg: &Config) -> Result<Value, String> {
    let list = crate::ticket_view::list(cfg)?;
    let inbox = Inbox::attach(&cfg.factory.state_root);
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
        "merge_train": merge_train(cfg),
        "ci": ci_section(&open, &history),
    }))
}

/// The merge-train section of the status (merge-train-status): the queue
/// in queue order with 1-based positions, the head, the most recently
/// written deploy record and the dropped heads. It reads the files the
/// merge train writes under `<state_root>/state/merge-train/` and never
/// changes them; a missing, unreadable or malformed directory or file
/// gives the empty/null values, never an error, so the status stays
/// available.
fn merge_train(cfg: &Config) -> Value {
    let root = cfg.factory.state_root.join("state").join("merge-train");
    let queue = train_queue(&root);
    let head = queue.first().cloned().map(|e| {
        json!({
            "ticket": e["ticket"],
            "number": e["number"],
            "commit": e["commit"],
        })
    });
    json!({
        "queue": queue,
        "queued": queue.len() as u64,
        "head": head,
        "deploy": train_deploy(&root),
        "failed": train_failed(&root),
    })
}

/// The entries of `queue.json` in queue order, as `{position, ticket,
/// number, commit, state}`: `position` 1-based (1 is the head), `commit`
/// the recorded head SHA or null, `state` `"head"` for position 1 and
/// `"queued"` for the rest. Empty when the file is missing, unreadable
/// or malformed.
fn train_queue(root: &Path) -> Vec<Value> {
    let Ok(text) = std::fs::read_to_string(root.join("queue.json")) else {
        return Vec::new();
    };
    let Ok(entries) = serde_json::from_str::<Vec<Value>>(&text) else {
        return Vec::new();
    };
    entries
        .into_iter()
        .enumerate()
        .map(|(i, e)| {
            let state = if i == 0 { "head" } else { "queued" };
            json!({
                "position": i as u64 + 1,
                "ticket": e["ticket"],
                "number": e["number"],
                "commit": e["commit"],
                "state": state,
            })
        })
        .collect()
}

/// The most recently written record in `deploy/`, as `{ticket, number,
/// commit, ok, exit_code, timed_out}` — without its `output` — or null
/// when no record exists. The latest modification time decides, a tie
/// going to the higher pull request number; an unreadable or malformed
/// latest record is null.
fn train_deploy(root: &Path) -> Value {
    let Ok(entries) = std::fs::read_dir(root.join("deploy")) else {
        return Value::Null;
    };
    let mut latest: Option<(SystemTime, u64, std::path::PathBuf)> = None;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(number) = name
            .strip_suffix(".json")
            .and_then(|n| n.parse::<u64>().ok())
        else {
            continue;
        };
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        let takes_the_place = match &latest {
            None => true,
            Some((t, n, _)) => mtime > *t || (mtime == *t && number > *n),
        };
        if takes_the_place {
            latest = Some((mtime, number, entry.path()));
        }
    }
    let Some((_, _, path)) = latest else {
        return Value::Null;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Value::Null;
    };
    let Ok(record) = serde_json::from_str::<Value>(&text) else {
        return Value::Null;
    };
    if !record.is_object() {
        return Value::Null;
    }
    json!({
        "ticket": record["ticket"],
        "number": record["number"],
        "commit": record["commit"],
        "ok": record["ok"],
        "exit_code": record["exit_code"],
        "timed_out": record["timed_out"],
    })
}

/// The entries of `failed.json` in file order, as `{ticket, number,
/// reason, refused}`. Empty when the file is missing, unreadable or
/// malformed.
fn train_failed(root: &Path) -> Value {
    let Ok(text) = std::fs::read_to_string(root.join("failed.json")) else {
        return json!([]);
    };
    let Ok(entries) = serde_json::from_str::<Vec<Value>>(&text) else {
        return json!([]);
    };
    let items = entries
        .into_iter()
        .map(|e| {
            json!({
                "ticket": e["ticket"],
                "number": e["number"],
                "reason": e["reason"],
                "refused": e["refused"],
            })
        })
        .collect();
    Value::Array(items)
}

/// The `ci` section of the status (ci-status): `{"items": [...]}` with
/// one entry per open ticket that has a CI result, in open-ticket
/// order, each entry the ticket's latest `ci.*` event in the history —
/// a later `ci.*` event for the same ticket replaces the earlier
/// result. A ticket without a `ci.*` event is left out, so with no
/// `ci.*` events at all the section is `{"items": []}`. Read-only over
/// the history: no lock, no write, no new event.
fn ci_section(open: &[Value], history: &[Event]) -> Value {
    let mut items = Vec::new();
    for t in open {
        let Some(ticket) = t["ticket"].as_str() else {
            continue;
        };
        let Some(latest) = history
            .iter()
            .rev()
            .find(|e| is_ci_result(&e.kind) && e.payload["ticket"] == json!(ticket))
        else {
            continue;
        };
        items.push(ci_result(latest));
    }
    json!({ "items": items })
}

/// Whether the event kind is one of the CI result kinds.
pub fn is_ci_result(kind: &str) -> bool {
    matches!(
        kind,
        "ci.pending" | "ci.passed" | "ci.failed" | "ci.timed_out"
    )
}

/// One `ci.*` event as its CI result object: `ticket`, the payload
/// `ticket`, the ticket the entry was found for; `status`, the part of
/// the kind after `ci.`; `event`, the kind; `number`, `commit` and
/// `reason` from the payload (null when absent); `missing`, `failing`
/// and `timed_out` from the payload (empty when absent); `refused`,
/// true only for a refused read. The project status `ci` section and
/// the Plant Manager packet's `ci` key both use this, so they never
/// disagree.
pub fn ci_result(e: &Event) -> Value {
    let p = &e.payload;
    json!({
        "ticket": p["ticket"],
        "status": e.kind.strip_prefix("ci.").unwrap_or(e.kind.as_str()),
        "event": e.kind,
        "number": p["number"],
        "commit": p["commit"],
        "missing": p["missing"].as_array().cloned().unwrap_or_default(),
        "failing": p["failing"].as_array().cloned().unwrap_or_default(),
        "timed_out": p["timed_out"].as_array().cloned().unwrap_or_default(),
        "refused": p["refused"] == json!(true),
        "reason": p["reason"],
    })
}

/// One missing numeric field of a status: 0, never a panic.
fn count(v: &Value) -> Value {
    v.as_u64().map(Value::from).unwrap_or_else(|| json!(0))
}

/// The compact portfolio summary of one project status (s37a): the
/// factory name, the ticket counts (without the items), the open
/// tickets counted per stage, the overdue ticket ids in timing order,
/// the attention count, the project coverage percent and the merge
/// train's count, head ticket and last deploy ok. Pure over the JSON
/// [`project_status`] returns, so the status stays the one source of
/// truth; a missing field is null, 0 or empty, never a panic.
pub fn summarize(status: &Value) -> Value {
    let tickets = &status["tickets"];
    let mut stages = serde_json::Map::new();
    if let Some(items) = tickets["items"].as_array() {
        for t in items {
            if let Some(stage) = t["stage"].as_str() {
                let n = stages.get(stage).and_then(Value::as_u64).unwrap_or(0) + 1;
                stages.insert(stage.to_owned(), Value::from(n));
            }
        }
    }
    let overdue = status["timing"]["tickets"]
        .as_array()
        .map(|ts| {
            ts.iter()
                .filter(|t| t["overdue"] == json!(true))
                .filter_map(|t| t["ticket"].as_str().map(Value::from))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let attention = status["attention"]
        .as_array()
        .map(|a| a.len() as u64)
        .unwrap_or(0);
    let coverage_percent = match &status["coverage"]["project"]["percent"] {
        v if v.is_number() => v.clone(),
        _ => Value::Null,
    };
    json!({
        "factory": status["factory"],
        "tickets": {
            "total": count(&tickets["total"]),
            "open": count(&tickets["open"]),
            "closed": count(&tickets["closed"]),
            "in_progress": count(&tickets["in_progress"]),
            "held_gates": count(&tickets["held_gates"]),
            "escalated": count(&tickets["escalated"]),
            "awaiting_pm": count(&tickets["awaiting_pm"]),
        },
        "stages": Value::Object(stages),
        "overdue": overdue,
        "attention": attention,
        "coverage_percent": coverage_percent,
        "merge_train": {
            "queued": count(&status["merge_train"]["queued"]),
            "head": status["merge_train"]["head"]["ticket"],
            "deploy_ok": status["merge_train"]["deploy"]["ok"],
        },
    })
}

/// The compact portfolio summary (s37a) of the project at `cfg`:
/// [`summarize`] over [`project_status`].
pub fn project_summary(cfg: &Config) -> Result<Value, String> {
    Ok(summarize(&project_status(cfg)?))
}
