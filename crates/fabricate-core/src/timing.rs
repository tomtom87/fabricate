//! Stage timings and ETAs (s24): a pure summary of the inbox history.
//!
//! The pipeline is the fixed stage order [`STAGES`]. An event's stage is
//! the part of its kind before the first `.` — the same rule
//! [`crate::ticket_view`] uses for its "stage" — except that "issue"
//! counts as "ticket" and "merge" as "pr"; events of any other stage are
//! ignored. A stage's duration is from its first event for a ticket to
//! the first later event of a later stage, or the ticket's
//! `ticket.closed`. Durations come from the most recently closed
//! tickets; an open ticket's ETA is the sum of the medians of its
//! remaining stages. No I/O, no clock: `now_ms` is passed in.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::event::Event;

/// The pipeline stages, in order.
pub const STAGES: [&str; 7] = ["ticket", "spec", "plan", "code", "pr", "gate", "pm"];
/// The most recently closed tickets whose durations count.
const RECENT: usize = 20;
/// The event that ends a ticket's last open stage.
const CLOSED: &str = "ticket.closed";

/// The pipeline index of an event kind's stage, or `None` when the stage
/// (the kind before the first `.`) is not a pipeline stage. "issue"
/// counts as "ticket" and "merge" as "pr".
fn stage_idx(kind: &str) -> Option<usize> {
    let stage = match kind.split('.').next()? {
        "issue" => "ticket",
        "merge" => "pr",
        other => other,
    };
    STAGES.iter().position(|s| *s == stage)
}

/// The median of `durations`: the middle value when the count is odd,
/// the mean of the two middle values (integer division) when even.
/// `None` when empty.
fn median(durations: &[u64]) -> Option<u64> {
    let mut s = durations.to_vec();
    s.sort_unstable();
    let n = s.len();
    if n == 0 {
        None
    } else if n % 2 == 1 {
        Some(s[n / 2])
    } else {
        Some((s[n / 2 - 1] + s[n / 2]) / 2)
    }
}

/// The stage timings and ETAs of `events` (the inbox history) for the
/// open tickets `open` (the open entries of [`crate::ticket_view::list`],
/// each with "ticket" and "title"), as of `now_ms`. Pure: no I/O, no
/// clock, no lock.
pub fn timing(events: &[Event], open: &[Value], now_ms: u64) -> Value {
    // History order: emitted_at_ms, then id.
    let mut history: Vec<&Event> = events.iter().collect();
    history.sort_by(|a, b| {
        a.emitted_at_ms
            .cmp(&b.emitted_at_ms)
            .then_with(|| a.id.cmp(&b.id))
    });

    // Ticket name -> its events in history order.
    let mut per_ticket: BTreeMap<String, Vec<&Event>> = BTreeMap::new();
    for e in &history {
        if let Some(t) = e.payload.get("ticket").and_then(Value::as_str) {
            per_ticket.entry(t.to_owned()).or_default().push(e);
        }
    }

    // The 20 most recently closed tickets (by ticket.closed time, ties by
    // ticket name); only their durations count.
    let mut closed: Vec<(u64, &str)> = per_ticket
        .iter()
        .filter_map(|(t, evs)| {
            evs.iter()
                .find(|e| e.kind == CLOSED)
                .map(|e| (e.emitted_at_ms, t.as_str()))
        })
        .collect();
    closed.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    let recent: Vec<&str> = closed.into_iter().take(RECENT).map(|(_, t)| t).collect();

    // Per pipeline stage, the durations of the recent completed tickets:
    // a stage starts at its first event for the ticket and ends at the
    // first later event of a later stage, or the ticket's ticket.closed.
    let mut samples: [Vec<u64>; 7] = Default::default();
    for t in &recent {
        let evs = &per_ticket[*t];
        let mut started = [false; 7];
        for (i, e) in evs.iter().enumerate() {
            let Some(idx) = stage_idx(&e.kind) else {
                continue;
            };
            if started[idx] {
                continue;
            }
            started[idx] = true;
            let end = evs[i + 1..].iter().find_map(|p| {
                if p.kind == CLOSED {
                    return Some(p.emitted_at_ms);
                }
                stage_idx(&p.kind)
                    .filter(|s| *s > idx)
                    .map(|_| p.emitted_at_ms)
            });
            if let Some(end) = end {
                samples[idx].push(end.saturating_sub(e.emitted_at_ms));
            }
        }
    }
    let medians: Vec<Option<u64>> = samples.iter().map(|s| median(s)).collect();

    let stages = STAGES
        .iter()
        .enumerate()
        .map(|(idx, stage)| {
            json!({
                "stage": stage,
                "samples": samples[idx].len(),
                "median_ms": medians[idx],
            })
        })
        .collect::<Vec<_>>();

    // One entry per open ticket, in open-list order: its current stage
    // (the stage of its last event), how long it has been in it, and the
    // ETA, the sum of the medians of its remaining stages.
    let mut tickets = Vec::with_capacity(open.len());
    for t in open {
        let evs = per_ticket.get(t["ticket"].as_str().unwrap_or(""));
        let current = evs
            .and_then(|evs| evs.last())
            .and_then(|e| stage_idx(&e.kind));
        let (stage, in_stage, remaining, eta) = match (current, evs) {
            (Some(idx), Some(evs)) => {
                let start = evs
                    .iter()
                    .find(|e| stage_idx(&e.kind) == Some(idx))
                    .map(|e| e.emitted_at_ms);
                let remaining = STAGES[idx..].to_vec();
                let eta = medians[idx..]
                    .iter()
                    .copied()
                    .try_fold(0u64, |sum, m| m.map(|m| sum + m));
                (
                    Some(STAGES[idx]),
                    start.map(|s| now_ms.saturating_sub(s)),
                    remaining,
                    eta,
                )
            }
            _ => (None, None, Vec::new(), None),
        };
        tickets.push(json!({
            "ticket": t["ticket"],
            "title": t["title"],
            "stage": stage,
            "in_stage_ms": in_stage,
            "remaining_stages": remaining,
            "eta_ms": eta,
        }));
    }

    json!({ "stages": stages, "tickets": tickets, "now_ms": now_ms })
}
