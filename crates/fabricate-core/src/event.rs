//! Events: a state changed somewhere, so work may start (docs/RULES.md §1).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::lanes::FinishStatus;

/// A job was queued on a lane: the scheduler may have a claim to make.
pub const JOB_QUEUED: &str = "job.queued";
/// The scheduler gave a queued job a slot. Informational.
pub const JOB_CLAIMED: &str = "job.claimed";
/// Whatever ran a job reports that it ended, freeing its slot.
pub const JOB_FINISHED: &str = "job.finished";

/// Someone opened a ticket: it needs a lane and a worktree.
pub const TICKET_OPENED: &str = "ticket.opened";
/// The ticket's worktree exists. Informational.
pub const TICKET_WORKTREE_READY: &str = "ticket.worktree.ready";
/// Someone closed a ticket: its worktree should be removed.
pub const TICKET_CLOSED: &str = "ticket.closed";
/// The ticket's worktree is gone. Informational.
pub const TICKET_WORKTREE_REMOVED: &str = "ticket.worktree.removed";

/// An issue was fetched from the forge into `<state_root>/issues/`.
pub const ISSUE_FETCHED: &str = "issue.fetched";

/// A held gate was resolved by a person or the control channel.
pub const GATE_RESOLVE: &str = "gate.resolve";

/// Kinds owned by the scheduler. They are never routed to lanes.
pub fn is_scheduler_kind(kind: &str) -> bool {
    matches!(kind, JOB_QUEUED | JOB_CLAIMED | JOB_FINISHED)
}

/// Kinds the factory itself handles (scheduler and ticket kinds). They are
/// never routed to lanes by `fabricate.toml`.
pub fn is_system_kind(kind: &str) -> bool {
    is_scheduler_kind(kind)
        || matches!(
            kind,
            TICKET_OPENED | TICKET_WORKTREE_READY | TICKET_CLOSED | TICKET_WORKTREE_REMOVED
        )
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum EventError {
    #[error("event kind `{0}` must be dot-separated lowercase segments like `spec.saved`")]
    BadKind(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    /// Sortable in emit order within one process; unique across processes.
    pub id: String,
    pub kind: String,
    /// Who emitted it (`cli`, `forge`, `hook:end-of-task`, ...).
    pub source: String,
    #[serde(default)]
    pub payload: serde_json::Value,
    /// Wall-clock stamp for display only; never used to schedule work.
    pub emitted_at_ms: u64,
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

impl Event {
    pub fn new(kind: &str, source: &str, payload: serde_json::Value) -> Result<Self, EventError> {
        validate_kind(kind)?;
        let emitted_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let id = format!("{emitted_at_ms:013}-{:08x}-{seq:06}", std::process::id());
        Ok(Event {
            id,
            kind: kind.to_owned(),
            source: source.to_owned(),
            payload,
            emitted_at_ms,
        })
    }

    pub fn job_queued(lane: &str, event_id: &str) -> Self {
        Self::new(
            JOB_QUEUED,
            "dispatcher",
            serde_json::json!({ "lane": lane, "event_id": event_id }),
        )
        .expect("static kind is valid")
    }

    pub fn job_claimed(lane: &str, event_id: &str, slot: u32) -> Self {
        Self::new(
            JOB_CLAIMED,
            "scheduler",
            serde_json::json!({ "lane": lane, "event_id": event_id, "slot": slot }),
        )
        .expect("static kind is valid")
    }

    pub fn job_finished(lane: &str, event_id: &str, status: FinishStatus) -> Self {
        Self::new(
            JOB_FINISHED,
            "worker",
            serde_json::json!({ "lane": lane, "event_id": event_id, "status": status }),
        )
        .expect("static kind is valid")
    }

    pub fn ticket_opened(ticket: &str, base: Option<&str>) -> Self {
        let mut payload = serde_json::json!({ "ticket": ticket });
        if let Some(base) = base {
            payload["base"] = serde_json::json!(base);
        }
        Self::new(TICKET_OPENED, "cli", payload).expect("static kind is valid")
    }

    pub fn ticket_worktree_ready(
        ticket: &str,
        path: &std::path::Path,
        branch: &str,
        backend: crate::probe::Backend,
    ) -> Self {
        Self::new(
            TICKET_WORKTREE_READY,
            "dispatcher",
            serde_json::json!({
                "ticket": ticket, "path": path, "branch": branch, "backend": backend
            }),
        )
        .expect("static kind is valid")
    }

    pub fn ticket_closed(ticket: &str) -> Self {
        Self::new(
            TICKET_CLOSED,
            "cli",
            serde_json::json!({ "ticket": ticket }),
        )
        .expect("static kind is valid")
    }

    pub fn ticket_worktree_removed(
        ticket: &str,
        path: &std::path::Path,
        branch: &str,
        backend: crate::probe::Backend,
    ) -> Self {
        Self::new(
            TICKET_WORKTREE_REMOVED,
            "dispatcher",
            serde_json::json!({
                "ticket": ticket, "path": path, "branch": branch, "backend": backend
            }),
        )
        .expect("static kind is valid")
    }

    pub fn issue_fetched(ticket: &str, number: u64, title: &str, file: &std::path::Path) -> Self {
        Self::new(
            ISSUE_FETCHED,
            "cli",
            serde_json::json!({
                "ticket": ticket,
                "issue": number,
                "title": title,
                "file": file
            }),
        )
        .expect("static kind is valid")
    }

    /// A held gate was resolved: `decision` is `pass` or `fail`.
    pub fn gate_resolve(
        ticket: &str,
        decision: &str,
        reason: &str,
        by: &str,
        source: &str,
    ) -> Self {
        Self::new(
            GATE_RESOLVE,
            source,
            serde_json::json!({ "ticket": ticket, "decision": decision, "reason": reason, "by": by }),
        )
        .expect("static kind is valid")
    }

    pub fn validate(&self) -> Result<(), EventError> {
        validate_kind(&self.kind)
    }

    /// The inbox file name for this event.
    pub fn file_name(&self) -> String {
        format!("event-{}.json", self.id)
    }
}

pub fn validate_kind(kind: &str) -> Result<(), EventError> {
    let ok = !kind.is_empty()
        && kind.split('.').all(|seg| {
            !seg.is_empty()
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
        });
    if ok {
        Ok(())
    } else {
        Err(EventError::BadKind(kind.to_owned()))
    }
}
