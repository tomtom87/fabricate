//! The coverage view for Logs & Coverage (s26): the latest coverage per open
//! ticket and for the project, with a short history for a sparkline.
//!
//! It is one read-only field on the project status. Everything derives from
//! the gate records, the inbox history and the open tickets that
//! [`crate::project_view::project_status`] already loads; it re-runs no
//! coverage and reads no LCOV file.

use serde_json::{json, Value};

use crate::config::{GateCheck, GateKind};
use crate::event::Event;
use crate::gate::{CheckResult, CheckStatus, GateRecord, GateReport};

/// How many samples the per-ticket history keeps.
const HISTORY_LEN: usize = 10;
/// The honest gap the view must state.
const GAP: &str = "coverage is measured per gate run over the changed code files only; there is no whole-repo coverage";

/// The check's status as a word.
fn status_word(s: CheckStatus) -> &'static str {
    match s {
        CheckStatus::Pass => "pass",
        CheckStatus::Fail => "fail",
        CheckStatus::Hold => "hold",
    }
}

/// An `Option` number as JSON, null when absent.
fn num<T: Into<Value>>(n: Option<T>) -> Value {
    match n {
        Some(v) => v.into(),
        None => Value::Null,
    }
}

/// The percent a coverage result reports: total hit over total lines,
/// integer. Null when there are no files or no lines.
fn percent_of(detail: &Value) -> Option<u64> {
    let files = detail.get("files")?.as_array()?;
    let mut hit = 0u64;
    let mut lines = 0u64;
    for f in files {
        hit += f.get("hit").and_then(Value::as_u64).unwrap_or(0);
        lines += f.get("lines").and_then(Value::as_u64).unwrap_or(0);
    }
    (lines > 0).then(|| hit * 100 / lines)
}

/// The min_percent a coverage sample reports: the detail's, else the
/// configured coverage check's (by name, then the first), else null.
fn min_percent_of(c: &CheckResult, checks: &[GateCheck]) -> Option<u32> {
    if let Some(n) = c.detail.get("min_percent").and_then(Value::as_u64) {
        return Some(n as u32);
    }
    checks
        .iter()
        .find(|k| k.kind == GateKind::Coverage && k.name() == c.name)
        .or_else(|| checks.iter().find(|k| k.kind == GateKind::Coverage))
        .map(|k| k.min_percent())
}

/// The emitted_at_ms of the event with this id, null when there is none.
fn at_ms_of(events: &[Event], event_id: &str) -> Option<u64> {
    events
        .iter()
        .find(|e| e.id == event_id)
        .map(|e| e.emitted_at_ms)
}

/// One coverage sample: the percent, the min_percent, the status, the event
/// and its time.
fn sample(c: &CheckResult, report: &GateReport, events: &[Event], checks: &[GateCheck]) -> Value {
    json!({
        "percent": num(percent_of(&c.detail)),
        "min_percent": num(min_percent_of(c, checks)),
        "status": status_word(c.status),
        "passed": c.status == CheckStatus::Pass,
        "event_id": report.event_id,
        "at_ms": num(at_ms_of(events, &report.event_id)),
    })
}

/// One coverage sample and the check it came from.
struct Sample {
    check: String,
    value: Value,
}

/// One ticket's coverage samples, oldest first: walk the record's history
/// oldest first and each report's checks in order, keeping the coverage ones.
fn samples_of(rec: &GateRecord, events: &[Event], checks: &[GateCheck]) -> Vec<Sample> {
    let mut out = Vec::new();
    for report in &rec.history {
        for c in &report.checks {
            if c.kind == GateKind::Coverage {
                out.push(Sample {
                    check: c.name.clone(),
                    value: sample(c, report, events, checks),
                });
            }
        }
    }
    out
}

/// The per-ticket entry: the latest sample's fields (all null when the
/// ticket has none) plus the percent of its last 10 samples, oldest first.
fn ticket_entry(
    ticket: &str,
    title: &Value,
    rec: Option<&GateRecord>,
    events: &[Event],
    checks: &[GateCheck],
) -> Value {
    let samples = rec
        .map(|r| samples_of(r, events, checks))
        .unwrap_or_default();
    // The percent of the last 10 samples, oldest first (nulls kept).
    let history: Vec<Value> = samples
        .iter()
        .rev()
        .take(HISTORY_LEN)
        .map(|s| s.value["percent"].clone())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    match samples.last() {
        Some(latest) => {
            let mut v = latest.value.clone();
            v["ticket"] = json!(ticket);
            v["title"] = title.clone();
            v["check"] = json!(latest.check);
            v["history"] = json!(history);
            v
        }
        None => json!({
            "ticket": ticket,
            "title": title,
            "check": Value::Null,
            "percent": Value::Null,
            "min_percent": Value::Null,
            "status": Value::Null,
            "passed": Value::Null,
            "event_id": Value::Null,
            "at_ms": Value::Null,
            "history": history,
        }),
    }
}

/// The latest sample across all records, tagged with its ticket and check.
struct Latest {
    ticket: String,
    check: String,
    /// The sample's at_ms, null counted as 0.
    at_ms: u64,
    /// The sample's position within its record's samples.
    order: usize,
    value: Value,
}

/// Whether `a` is the later of two samples: the greater at_ms (null as 0);
/// on a tie, the later sample in that record's order; across records, the
/// ticket name ascending.
fn later(a: &Latest, b: &Latest) -> bool {
    if a.at_ms != b.at_ms {
        return a.at_ms > b.at_ms;
    }
    if a.ticket == b.ticket {
        return a.order > b.order;
    }
    a.ticket < b.ticket
}

/// The project's latest coverage sample across all records, or null when
/// there is none.
fn project_latest(gates: &[GateRecord], events: &[Event], checks: &[GateCheck]) -> Value {
    let mut best: Option<Latest> = None;
    for rec in gates {
        for (order, s) in samples_of(rec, events, checks).iter().enumerate() {
            let cand = Latest {
                ticket: rec.ticket.clone(),
                check: s.check.clone(),
                at_ms: s.value["at_ms"].as_u64().unwrap_or(0),
                order,
                value: s.value.clone(),
            };
            let better = match &best {
                None => true,
                Some(b) => later(&cand, b),
            };
            if better {
                best = Some(cand);
            }
        }
    }
    match best {
        None => Value::Null,
        Some(b) => {
            let mut v = b.value.clone();
            v["ticket"] = json!(b.ticket);
            v["check"] = json!(b.check);
            v
        }
    }
}

/// The coverage field of the project status.
pub fn coverage(
    gates: &[GateRecord],
    events: &[Event],
    open: &[Value],
    checks: &[GateCheck],
) -> Value {
    let configured = checks.iter().any(|c| c.kind == GateKind::Coverage);
    let min_percent = checks
        .iter()
        .find(|c| c.kind == GateKind::Coverage)
        .map(|c| c.min_percent());
    let tickets: Vec<Value> = open
        .iter()
        .map(|t| {
            let ticket = t["ticket"].as_str().unwrap_or("");
            ticket_entry(
                ticket,
                &t["title"],
                gates.iter().find(|g| g.ticket == ticket),
                events,
                checks,
            )
        })
        .collect();
    json!({
        "configured": configured,
        "min_percent": num(min_percent),
        "history_len": HISTORY_LEN,
        "project": project_latest(gates, events, checks),
        "tickets": tickets,
        "gap": GAP,
    })
}
