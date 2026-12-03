//! Events: a state changed somewhere, so work may start (docs/RULES.md §1).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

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
