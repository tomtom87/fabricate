//! The dispatcher: inbox event -> route -> lane job -> archive.
//!
//! It runs only when told an event file exists (by the daemon's
//! filesystem watcher, or by an explicit drain). It never sleeps, polls or
//! retries on a timer (docs/RULES.md §1).

use std::path::Path;

use serde::Deserialize;

use std::path::PathBuf;

use crate::config::{Config, Stage};
use crate::event::{self, Event};
use crate::inbox::{Inbox, InboxError};
use crate::lanes::{FinishStatus, LaneError, LaneStore};
use crate::probe::{Backend, MachineProfile, ProbeInput};
use crate::router::Router;
use crate::tickets::{self, TicketError, TicketReader, TicketRecord};
use crate::worktree::{self, WorktreeRequest, WorktreeTools};
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum DispatchError {
    #[error(transparent)]
    Inbox(#[from] InboxError),
    #[error(transparent)]
    Lane(#[from] LaneError),
    #[error(transparent)]
    Ticket(#[from] TicketError),
    #[error("cannot write machine state: {0}")]
    Machine(#[from] std::io::Error),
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
    /// A `ticket.opened` was handled. `created` is false for a replay of a
    /// ticket that was already open (nothing was touched).
    TicketOpened {
        ticket: String,
        path: PathBuf,
        branch: String,
        backend: Backend,
        reason: String,
        created: bool,
    },
    /// A `ticket.closed` was handled. `removed` is false for a replay of a
    /// ticket that is already gone (nothing was touched). `backend` is
    /// `None` when there was no record to read it from.
    TicketClosed {
        ticket: String,
        path: PathBuf,
        branch: String,
        backend: Option<Backend>,
        removed: bool,
    },
    /// A claimed job on a lane with a built-in stage ran it. `result` is
    /// the event kind it announced (`spec.linted`, `plan.approved`, ...),
    /// or `error` when the stage could not run; the job is finished either
    /// way, freeing the slot.
    StageRan {
        lane: String,
        event_id: String,
        stage: Stage,
        result: String,
        detail: serde_json::Value,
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

/// Probe this machine for the configured repo and worktrees root. Read-only:
/// takes no lock and creates nothing, so it is safe next to a running daemon.
pub fn probe_machine(cfg: &Config) -> MachineProfile {
    let root = cfg.worktrees_root();
    MachineProfile::probe(&ProbeInput {
        git_program: cfg.tools.git(),
        cp_program: cfg.tools.cp(),
        coworktree_program: cfg.tools.coworktree(),
        worktrees_root: &root,
        checkout: cfg.repo.as_ref().and_then(|r| r.checkout.as_deref()),
        preference: cfg.worktrees.backend.into(),
    })
}

#[derive(Debug, Clone)]
pub struct Dispatcher {
    cfg: Config,
    inbox: Inbox,
    router: Router,
    lanes: LaneStore,
}

impl Dispatcher {
    pub fn open(cfg: &Config) -> Result<Self, DispatchError> {
        let root = &cfg.factory.state_root;
        Ok(Dispatcher {
            cfg: cfg.clone(),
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
        if event::is_system_kind(&event.kind) {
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
            event::JOB_CLAIMED => self.handle_claimed(path, file, event),
            event::TICKET_OPENED => self.handle_ticket_opened(path, file, event),
            event::TICKET_CLOSED => self.handle_ticket_closed(path, file, event),
            _ => {
                self.inbox.mark_processed(path)?;
                Ok(Outcome::Announced {
                    kind: event.kind.clone(),
                })
            }
        }
    }

    /// A job took a slot. If its lane has a built-in stage, run it now: the
    /// claim is the event that starts the work. The stage announces its
    /// result as an event (routed on by `fabricate.toml`) and finishes the
    /// job, which frees the slot for the next one.
    fn handle_claimed(
        &self,
        path: &Path,
        file: &str,
        event: &Event,
    ) -> Result<Outcome, DispatchError> {
        #[derive(Deserialize)]
        struct Claimed {
            lane: String,
            event_id: String,
        }
        let announced = |this: &Self| -> Result<Outcome, DispatchError> {
            this.inbox.mark_processed(path)?;
            Ok(Outcome::Announced {
                kind: event.kind.clone(),
            })
        };
        let Ok(c) = serde_json::from_value::<Claimed>(event.payload.clone()) else {
            return self.reject(
                path,
                file,
                "bad `job.claimed` payload (lane, event_id)".into(),
            );
        };
        let Some(stage) = self
            .cfg
            .lanes
            .iter()
            .find(|l| l.name == c.lane)
            .and_then(|l| l.stage)
        else {
            return announced(self);
        };
        // The job's own event was archived when it was routed.
        let job_file = self
            .inbox
            .processed_dir()
            .join(format!("event-{}.json", c.event_id));
        let (result, detail, status) = match self.inbox.read(&job_file) {
            Err(e) => (
                "error".to_owned(),
                json!({ "reason": format!("cannot read the job's event: {e}") }),
                FinishStatus::Failed,
            ),
            Ok(job) => match self.run_stage(stage, &job) {
                Ok((kind, payload)) => {
                    self.inbox.emit(
                        &Event::new(kind, "dispatcher", payload.clone()).expect("static kind"),
                    )?;
                    (kind.to_owned(), payload, FinishStatus::Ok)
                }
                Err(reason) => (
                    "error".to_owned(),
                    json!({ "reason": reason }),
                    FinishStatus::Failed,
                ),
            },
        };
        self.inbox
            .emit(&Event::job_finished(&c.lane, &c.event_id, status))?;
        self.inbox.mark_processed(path)?;
        Ok(Outcome::StageRan {
            lane: c.lane,
            event_id: c.event_id,
            stage,
            result,
            detail,
        })
    }

    /// Run a stage for the job's event. `Ok((kind, payload))` to announce,
    /// or `Err(reason)` when it could not run.
    fn run_stage(
        &self,
        stage: Stage,
        job: &Event,
    ) -> Result<(&'static str, serde_json::Value), String> {
        let checkout = self
            .cfg
            .repo
            .as_ref()
            .and_then(|r| r.checkout.as_deref())
            .ok_or("no `repo.checkout` is configured to read specs and plans from")?;
        let arg = |key: &str| -> Result<String, String> {
            job.payload
                .get(key)
                .and_then(|v| v.as_str())
                .map(str::to_owned)
                .ok_or_else(|| format!("`{}` payload needs `{key}`", job.kind))
        };
        match stage {
            Stage::SpecLint => {
                let rel = arg("spec")?;
                let p = crate::grill::repo_path(checkout, &rel)?;
                let text = std::fs::read_to_string(&p)
                    .map_err(|e| format!("cannot read spec {rel}: {e}"))?;
                let spec = crate::spec::Spec::parse(&text);
                let findings = crate::spec::lint(&spec, &self.cfg.specs.limits());
                let payload = json!({ "spec": rel, "name": spec.name, "findings": findings });
                Ok((
                    if findings.is_empty() {
                        "spec.linted"
                    } else {
                        "spec.rejected"
                    },
                    payload,
                ))
            }
            Stage::Grill => {
                let rel = arg("plan")?;
                let specs_dir = self.cfg.specs.dir();
                let report = crate::grill::grill_plan(&crate::grill::GrillInput {
                    checkout,
                    state_root: &self.cfg.factory.state_root,
                    specs_dir: &specs_dir,
                    plan: &rel,
                    event_id: &job.id,
                    limits: self.cfg.specs.limits(),
                    grill: &self.cfg.grill,
                })
                .map_err(|e| e.to_string())?;
                let mut payload = json!({
                    "plan": rel,
                    "spec": report.record.spec,
                    "name": report.record.name,
                    "status": report.record.status,
                    "failed_rounds": report.record.failed_rounds,
                });
                use crate::grill::Verdict as V;
                match &report.verdict {
                    V::Approved { round } => payload["round"] = json!(round),
                    V::Revise { round, objections } => {
                        payload["round"] = json!(round);
                        payload["objections"] = json!(objections);
                    }
                    V::Escalated { rounds, objections } => {
                        payload["rounds"] = json!(rounds);
                        payload["objections"] = json!(objections);
                    }
                    V::Oversized { tokens, limit } => {
                        payload["tokens"] = json!(tokens);
                        payload["limit"] = json!(limit);
                    }
                    V::ReviewerFailed { reason } | V::Blocked { reason } => {
                        payload["reason"] = json!(reason)
                    }
                }
                Ok((report.verdict.kind(), payload))
            }
        }
    }

    /// Probe this machine now and record the result in `state/machine.json`.
    /// The daemon calls this at start; opening a ticket does too, so the
    /// recorded backend is always the one that was just used.
    pub fn record_machine_profile(&self) -> Result<MachineProfile, DispatchError> {
        let profile = probe_machine(&self.cfg);
        profile.write(&self.cfg.factory.state_root)?;
        Ok(profile)
    }

    fn handle_ticket_opened(
        &self,
        path: &Path,
        file: &str,
        event: &Event,
    ) -> Result<Outcome, DispatchError> {
        #[derive(Deserialize)]
        struct Opened {
            ticket: String,
            #[serde(default)]
            base: Option<String>,
        }
        let req: Opened = match serde_json::from_value(event.payload.clone()) {
            Ok(r) => r,
            Err(e) => {
                return self.reject(
                    path,
                    file,
                    format!("bad `ticket.opened` payload (ticket): {e}"),
                )
            }
        };
        let branch = match worktree::ticket_branch(&req.ticket) {
            Ok(b) => b,
            Err(e) => return self.reject(path, file, e.to_string()),
        };
        // Validate everything before touching disk.
        if let Some(base) = req.base.as_deref() {
            if let Err(e) = worktree::safe_arg("base ref", base) {
                return self.reject(path, file, e.to_string());
            }
        }
        let state_root = &self.cfg.factory.state_root;
        let root = self.cfg.worktrees_root();
        let wt_path = root.join(&req.ticket);

        // A replay of a ticket that is already open changes nothing.
        if let Some(rec) = TicketReader::new(state_root).get(&req.ticket)? {
            self.inbox.mark_processed(path)?;
            return Ok(Outcome::TicketOpened {
                ticket: rec.ticket,
                path: rec.path,
                branch: rec.branch,
                backend: rec.backend,
                reason: rec.reason,
                created: false,
            });
        }
        let Some(checkout) = self.cfg.repo.as_ref().and_then(|r| r.checkout.as_ref()) else {
            return self.reject(
                path,
                file,
                "no `repo.checkout` is configured to make worktrees from".into(),
            );
        };
        if wt_path.exists() {
            return self.reject(
                path,
                file,
                format!(
                    "{} already exists and is not a recorded ticket",
                    wt_path.display()
                ),
            );
        }
        if let Err(e) = std::fs::create_dir_all(&root) {
            return self.reject(path, file, format!("cannot create {}: {e}", root.display()));
        }

        let profile = self.record_machine_profile()?;
        let tools = WorktreeTools {
            git: self.cfg.tools.git().to_owned(),
            coworktree: profile.coworktree.clone(),
        };
        let wt_req = WorktreeRequest {
            checkout,
            path: &wt_path,
            branch: &branch,
            base: req.base.as_deref(),
        };
        if let Err(e) = worktree::add_worktree(profile.backend, &tools, &wt_req) {
            return self.reject(path, file, e.to_string());
        }
        tickets::save(
            state_root,
            &TicketRecord {
                ticket: req.ticket.clone(),
                branch: branch.clone(),
                path: wt_path.clone(),
                backend: profile.backend,
                reason: profile.reason.clone(),
                base: req.base.clone(),
                event_id: event.id.clone(),
            },
        )?;
        self.inbox.emit(&Event::ticket_worktree_ready(
            &req.ticket,
            &wt_path,
            &branch,
            profile.backend,
        ))?;
        self.inbox.mark_processed(path)?;
        Ok(Outcome::TicketOpened {
            ticket: req.ticket,
            path: wt_path,
            branch,
            backend: profile.backend,
            reason: profile.reason,
            created: true,
        })
    }

    fn worktree_tools(&self) -> WorktreeTools {
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        WorktreeTools {
            git: self.cfg.tools.git().to_owned(),
            coworktree: crate::probe::resolve_program(self.cfg.tools.coworktree(), &path_var),
        }
    }

    fn handle_ticket_closed(
        &self,
        path: &Path,
        file: &str,
        event: &Event,
    ) -> Result<Outcome, DispatchError> {
        #[derive(Deserialize)]
        struct Closed {
            ticket: String,
        }
        let req: Closed = match serde_json::from_value(event.payload.clone()) {
            Ok(r) => r,
            Err(e) => {
                return self.reject(
                    path,
                    file,
                    format!("bad `ticket.closed` payload (ticket): {e}"),
                )
            }
        };
        let branch = match worktree::ticket_branch(&req.ticket) {
            Ok(b) => b,
            Err(e) => return self.reject(path, file, e.to_string()),
        };
        let state_root = &self.cfg.factory.state_root;
        let wt_path = self.cfg.worktrees_root().join(&req.ticket);

        // A replay (or a close of a ticket that was never opened) of a
        // path that is not a recorded ticket: do nothing, unless an
        // unrecorded directory is in the way — we will not delete it.
        let rec = TicketReader::new(state_root).get(&req.ticket)?;
        if rec.is_none() {
            if wt_path.exists() {
                return self.reject(
                    path,
                    file,
                    format!(
                        "{} already exists and is not a recorded ticket",
                        wt_path.display()
                    ),
                );
            }
            self.inbox.mark_processed(path)?;
            return Ok(Outcome::TicketClosed {
                ticket: req.ticket,
                path: wt_path,
                branch,
                backend: None,
                removed: false,
            });
        }
        let rec = rec.unwrap();
        let Some(checkout) = self.cfg.repo.as_ref().and_then(|r| r.checkout.as_ref()) else {
            return self.reject(
                path,
                file,
                "no `repo.checkout` is configured to remove worktrees from".into(),
            );
        };
        let tools = self.worktree_tools();
        if let Err(e) = worktree::remove_worktree(rec.backend, &tools, checkout, &rec.path) {
            if rec.path.exists() {
                return self.reject(path, file, e.to_string());
            }
            // The directory is already gone; drop the record anyway so a
            // vanished worktree does not leave a stale ticket.
        }
        tickets::remove(state_root, &rec.ticket)?;
        self.inbox.emit(&Event::ticket_worktree_removed(
            &rec.ticket,
            &rec.path,
            &rec.branch,
            rec.backend,
        ))?;
        self.inbox.mark_processed(path)?;
        Ok(Outcome::TicketClosed {
            ticket: rec.ticket,
            path: rec.path,
            branch: rec.branch,
            backend: Some(rec.backend),
            removed: true,
        })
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
