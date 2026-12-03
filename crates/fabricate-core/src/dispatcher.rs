//! The dispatcher: inbox event -> route -> lane job -> archive.
//!
//! It runs only when told an event file exists (by the daemon's
//! filesystem watcher, or by an explicit drain). It never sleeps, polls or
//! retries on a timer (docs/RULES.md §1).

use std::path::Path;

use serde::Deserialize;

use crate::config::Config;
use crate::event::{self, Event};
use crate::inbox::{Inbox, InboxError};
use crate::lanes::{FinishStatus, LaneError, LaneStore};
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
    /// A `job.queued` was handled: these jobs were given slots.
    Scheduled { lane: String, claimed: Vec<Claim> },
    /// A `job.finished` was handled: the slot was freed, and `claimed` are
    /// the queued jobs that took free slots as a result.
    Finished {
        lane: String,
        event_id: String,
        status: FinishStatus,
        claimed: Vec<Claim>,
    },
    /// An informational scheduler event (`job.claimed`), archived.
    Announced { kind: String },
    /// The file was already handled (or removed) before we got to it.
    Gone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub event_id: String,
    pub slot: u32,
}

#[derive(Deserialize)]
struct JobRef {
    lane: String,
}

#[derive(Deserialize)]
struct FinishRef {
    lane: String,
    event_id: String,
    status: FinishStatus,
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
        if event::is_scheduler_kind(&event.kind) {
            return self.handle_scheduler(path, &file, &event);
        }
        let Some(lane) = self.router.lane_for(&event.kind) else {
            let reason = format!("no route for kind `{}`", event.kind);
            self.inbox.mark_rejected(path, &reason)?;
            return Ok(Outcome::Rejected { file, reason });
        };
        let new_job = self.lanes.enqueue(lane, &event)?.is_some();
        if new_job {
            // The state change that matters: a job is waiting on this lane.
            self.inbox.emit(&Event::job_queued(lane, &event.id))?;
        }
        self.inbox.mark_processed(path)?;
        Ok(Outcome::Routed {
            event_id: event.id,
            lane: lane.to_owned(),
            new_job,
        })
    }

    fn reject(&self, path: &Path, file: &str, reason: String) -> Result<Outcome, DispatchError> {
        self.inbox.mark_rejected(path, &reason)?;
        Ok(Outcome::Rejected {
            file: file.to_owned(),
            reason,
        })
    }

    /// Give every free slot on `lane` a queued job, announcing each claim.
    fn claim_all(&self, lane: &str) -> Result<Vec<Claim>, DispatchError> {
        let mut claimed = Vec::new();
        while let Some(run) = self.lanes.claim_next(lane)? {
            self.inbox
                .emit(&Event::job_claimed(lane, &run.job.event_id, run.slot))?;
            claimed.push(Claim {
                event_id: run.job.event_id,
                slot: run.slot,
            });
        }
        Ok(claimed)
    }

    fn handle_scheduler(
        &self,
        path: &Path,
        file: &str,
        event: &Event,
    ) -> Result<Outcome, DispatchError> {
        let bad = |what: &str, e: &dyn std::fmt::Display| {
            format!("bad `{}` payload ({what}): {e}", event.kind)
        };
        match event.kind.as_str() {
            event::JOB_QUEUED => {
                let r: JobRef = match serde_json::from_value(event.payload.clone()) {
                    Ok(r) => r,
                    Err(e) => return self.reject(path, file, bad("lane", &e)),
                };
                match self.claim_all(&r.lane) {
                    Ok(claimed) => {
                        self.inbox.mark_processed(path)?;
                        Ok(Outcome::Scheduled {
                            lane: r.lane,
                            claimed,
                        })
                    }
                    Err(DispatchError::Lane(e @ LaneError::UnknownLane(_))) => {
                        self.reject(path, file, e.to_string())
                    }
                    Err(e) => Err(e),
                }
            }
            event::JOB_FINISHED => {
                let r: FinishRef = match serde_json::from_value(event.payload.clone()) {
                    Ok(r) => r,
                    Err(e) => return self.reject(path, file, bad("lane, event_id, status", &e)),
                };
                match self.lanes.finish(&r.lane, &r.event_id, r.status) {
                    Ok(_) => {}
                    Err(e @ (LaneError::UnknownLane(_) | LaneError::NotRunning { .. })) => {
                        return self.reject(path, file, e.to_string());
                    }
                    Err(e) => return Err(e.into()),
                }
                // The freed slot is the event: hand it to the next waiting job.
                let claimed = self.claim_all(&r.lane)?;
                self.inbox.mark_processed(path)?;
                Ok(Outcome::Finished {
                    lane: r.lane,
                    event_id: r.event_id,
                    status: r.status,
                    claimed,
                })
            }
            _ => {
                self.inbox.mark_processed(path)?;
                Ok(Outcome::Announced {
                    kind: event.kind.clone(),
                })
            }
        }
    }

    /// Handle pending events in emit order until the inbox is empty,
    /// including the events that handling raises (`job.queued`,
    /// `job.claimed`). Used at startup, so events that arrived while the
    /// daemon was down are not lost.
    pub fn drain(&self) -> Result<Vec<Outcome>, DispatchError> {
        let mut outcomes = Vec::new();
        loop {
            let pending = self.inbox.pending()?;
            if pending.is_empty() {
                return Ok(outcomes);
            }
            for p in &pending {
                outcomes.push(self.handle(p)?);
            }
        }
    }

    /// Raise `job.queued` for every lane that has waiting jobs and a free
    /// slot. A daemon start (or a config change that adds slots) is the
    /// event; call it once at startup. Returns how many lanes were woken.
    pub fn reconcile(&self) -> Result<usize, DispatchError> {
        let mut woken = 0;
        for lane in self.lanes.snapshot()? {
            if let Some(first) = lane.queued.first() {
                if lane.running.len() < lane.slots as usize {
                    self.inbox
                        .emit(&Event::job_queued(&lane.lane, &first.event_id))?;
                    woken += 1;
                }
            }
        }
        Ok(woken)
    }
}
