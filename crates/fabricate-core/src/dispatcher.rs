//! The dispatcher: inbox event -> route -> lane job -> archive.
//!
//! It runs only when told an event file exists (by the daemon's
//! filesystem watcher, or by an explicit drain). It never sleeps, polls or
//! retries on a timer (docs/RULES.md §1).

use std::path::Path;

use crate::config::Config;
use crate::inbox::{Inbox, InboxError};
use crate::lanes::{LaneError, LaneStore};
use crate::router::Router;

#[derive(Debug, thiserror::Error)]
pub enum DispatchError {
    #[error(transparent)]
    Inbox(#[from] InboxError),
    #[error(transparent)]
    Lane(#[from] LaneError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The event was routed. `new_job` is false for a replayed event.
    Routed {
        event_id: String,
        lane: String,
        new_job: bool,
    },
    /// Unroutable or malformed; moved to `inbox/rejected/` with a reason.
    Rejected { file: String, reason: String },
    /// The file was already handled (or removed) before we got to it.
    Gone,
}

#[derive(Debug, Clone)]
pub struct Dispatcher {
    inbox: Inbox,
    router: Router,
    lanes: LaneStore,
}

impl Dispatcher {
    pub fn open(cfg: &Config) -> Result<Self, DispatchError> {
        let root = &cfg.factory.state_root;
        Ok(Dispatcher {
            inbox: Inbox::open(root)?,
            router: Router::new(&cfg.routes),
            lanes: LaneStore::open(root, &cfg.lanes)?,
        })
    }

    pub fn inbox(&self) -> &Inbox {
        &self.inbox
    }

    pub fn lanes(&self) -> &LaneStore {
        &self.lanes
    }

    /// Handle one event file.
    pub fn handle(&self, path: &Path) -> Result<Outcome, DispatchError> {
        if !path.exists() {
            return Ok(Outcome::Gone);
        }
        let file = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let event = match self.inbox.read(path) {
            Ok(ev) => ev,
            Err(InboxError::Malformed { reason, .. }) => {
                let reason = format!("malformed: {reason}");
                self.inbox.mark_rejected(path, &reason)?;
                return Ok(Outcome::Rejected { file, reason });
            }
            Err(e) => return Err(e.into()),
        };
        let Some(lane) = self.router.lane_for(&event.kind) else {
            let reason = format!("no route for kind `{}`", event.kind);
            self.inbox.mark_rejected(path, &reason)?;
            return Ok(Outcome::Rejected { file, reason });
        };
        let new_job = self.lanes.enqueue(lane, &event)?.is_some();
        self.inbox.mark_processed(path)?;
        Ok(Outcome::Routed {
            event_id: event.id,
            lane: lane.to_owned(),
            new_job,
        })
    }

    /// Handle every pending event in emit order (used at startup, so events
    /// that arrived while the daemon was down are not lost).
    pub fn drain(&self) -> Result<Vec<Outcome>, DispatchError> {
        self.inbox
            .pending()?
            .iter()
            .map(|p| self.handle(p))
            .collect()
    }
}
