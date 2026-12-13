//! Local-only metrics and an event log tail, derived from the inbox audit
//! trail. Strictly read-only: computed on request from the stored events,
//! writes nothing, takes no lock, and uses no timers, caches or clocks
//! (docs/RULES.md §1).

use std::collections::BTreeMap;

use serde::Serialize;

use crate::event::Event;
use crate::inbox::{Inbox, InboxError};

/// A summary of the events the factory has seen.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Metrics {
    /// Counted events (pending and processed, after the `since_ms` cut).
    pub events: u64,
    /// Event files in `rejected/`.
    pub rejected: u64,
    /// Earliest `emitted_at_ms` of the counted events.
    pub first_ms: Option<u64>,
    /// Latest `emitted_at_ms` of the counted events.
    pub last_ms: Option<u64>,
    /// Count per event kind.
    pub kinds: BTreeMap<String, u64>,
    /// Per-lane job counts and durations.
    pub lanes: BTreeMap<String, LaneMetrics>,
    /// Gate outcomes, counted from the `gate.*` kinds.
    pub gate: GateMetrics,
    /// Code outcomes, counted from the `code.*` kinds.
    pub code: CodeMetrics,
}

/// The jobs one lane has seen.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct LaneMetrics {
    pub claimed: u64,
    pub finished_ok: u64,
    pub finished_failed: u64,
    /// Durations of finishes that had a counted claim for the same
    /// (lane, event_id).
    pub durations: Durations,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Durations {
    pub count: u64,
    pub total_ms: u64,
    pub min_ms: Option<u64>,
    pub max_ms: Option<u64>,
    /// `total_ms / count`, integer division; None when `count` is 0.
    pub mean_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct GateMetrics {
    pub passed: u64,
    pub failed: u64,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct CodeMetrics {
    pub done: u64,
    pub failed: u64,
    pub rejected: u64,
    pub escalated: u64,
}

/// Summarize `events`. Pure: no I/O, no clock. Events with
/// `emitted_at_ms < since_ms` are ignored entirely — including a claim, so
/// a later finish of it adds no duration.
pub fn summarize(events: &[Event], rejected: u64, since_ms: Option<u64>) -> Metrics {
    let mut m = Metrics {
        rejected,
        ..Default::default()
    };
    // (lane, event_id) -> claimed at, so a matching finish can measure the
    // duration.
    let mut claims: BTreeMap<(String, String), u64> = BTreeMap::new();
    for e in events {
        if let Some(since) = since_ms {
            if e.emitted_at_ms < since {
                continue;
            }
        }
        m.events += 1;
        m.first_ms = Some(
            m.first_ms
                .map_or(e.emitted_at_ms, |f| f.min(e.emitted_at_ms)),
        );
        m.last_ms = Some(
            m.last_ms
                .map_or(e.emitted_at_ms, |l| l.max(e.emitted_at_ms)),
        );
        *m.kinds.entry(e.kind.clone()).or_default() += 1;

        let lane = e.payload.get("lane").and_then(|v| v.as_str());
        let event_id = e.payload.get("event_id").and_then(|v| v.as_str());
        match (e.kind.as_str(), lane, event_id) {
            ("job.claimed", Some(lane), Some(event_id)) => {
                m.lanes.entry(lane.to_owned()).or_default().claimed += 1;
                claims.insert((lane.to_owned(), event_id.to_owned()), e.emitted_at_ms);
            }
            ("job.finished", Some(lane), Some(event_id)) => {
                let lm = m.lanes.entry(lane.to_owned()).or_default();
                if e.payload.get("status") == Some(&serde_json::json!("ok")) {
                    lm.finished_ok += 1;
                } else {
                    lm.finished_failed += 1;
                }
                if let Some(claimed_at) = claims.remove(&(lane.to_owned(), event_id.to_owned())) {
                    let d = e.emitted_at_ms.saturating_sub(claimed_at);
                    let dur = &mut lm.durations;
                    dur.count += 1;
                    dur.total_ms += d;
                    dur.min_ms = Some(dur.min_ms.map_or(d, |min| min.min(d)));
                    dur.max_ms = Some(dur.max_ms.map_or(d, |max| max.max(d)));
                }
            }
            _ => {}
        }
    }
    for lm in m.lanes.values_mut() {
        lm.durations.mean_ms = lm.durations.total_ms.checked_div(lm.durations.count);
    }
    // Read from the kinds map: each kind is counted once.
    m.gate.passed = m.kinds.get("gate.passed").copied().unwrap_or(0);
    m.gate.failed = m.kinds.get("gate.failed").copied().unwrap_or(0);
    m.code.done = m.kinds.get("code.done").copied().unwrap_or(0);
    m.code.failed = m.kinds.get("code.failed").copied().unwrap_or(0);
    m.code.rejected = m.kinds.get("code.rejected").copied().unwrap_or(0);
    m.code.escalated = m.kinds.get("code.escalated").copied().unwrap_or(0);
    m
}

/// The metrics of an inbox's audit trail: every readable event in
/// `events/` and `processed/`, plus the count of `rejected/`.
pub fn collect(inbox: &Inbox, since_ms: Option<u64>) -> Result<Metrics, InboxError> {
    Ok(summarize(
        &inbox.history()?,
        inbox.rejected_count() as u64,
        since_ms,
    ))
}

/// The last `last` events of the inbox's history, emit order kept (oldest
/// first), whose kind matches `kind`: an exact match, or when the filter
/// ends in `.*` a prefix match on the part before the `*` (`gate.*`
/// matches `gate.passed`, not `gatex.y`).
pub fn tail(inbox: &Inbox, last: usize, kind: Option<&str>) -> Result<Vec<Event>, InboxError> {
    let history = inbox.history()?;
    let matched: Vec<Event> = match kind {
        Some(kind) => history
            .into_iter()
            .filter(|e| kind_matches(kind, &e.kind))
            .collect(),
        None => history,
    };
    let start = matched.len().saturating_sub(last);
    Ok(matched.into_iter().skip(start).collect())
}

fn kind_matches(filter: &str, kind: &str) -> bool {
    match filter.strip_suffix('*') {
        Some(prefix) if prefix.ends_with('.') => kind.starts_with(prefix),
        _ => filter == kind,
    }
}
