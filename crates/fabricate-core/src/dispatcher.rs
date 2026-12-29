//! The dispatcher: inbox event -> route -> lane job -> archive.
//!
//! It runs only when told an event file exists (by the daemon's
//! filesystem watcher, or by an explicit drain). It never sleeps, polls or
//! retries on a timer (docs/RULES.md §1).

use std::path::Path;

use serde::Deserialize;
use serde_json::{json, Value};

use std::path::PathBuf;

use crate::config::{Config, Stage};
use crate::event::{self, Event};
use crate::inbox::{Inbox, InboxError};
use crate::lanes::{FinishStatus, LaneError, LaneStore};
use crate::probe::{Backend, MachineProfile, ProbeInput};
use crate::router::Router;
use crate::tickets::{self, TicketError, TicketReader, TicketRecord};
use crate::worker::WorkQueue;
use crate::worktree::{self, WorktreeRequest, WorktreeTools};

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
    #[error("a reload cannot move the state root: {0} -> {1}")]
    StateRootMoved(PathBuf, PathBuf),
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
    /// A claimed job on a staged lane was handed to its workers as a work
    /// order (`state/work/<lane>/pending/`). `new` is false for a replay.
    Dispatched {
        lane: String,
        event_id: String,
        stage: Stage,
        new: bool,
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

/// Run a git command in `checkout` with the configured git program and
/// report whether it exited 0. A spawn failure counts as a failure. Used for
/// the best-effort base fetch when opening a ticket.
fn git_ok(git: &str, checkout: &Path, args: &[&str]) -> bool {
    std::process::Command::new(git)
        .arg("-C")
        .arg(checkout)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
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

    pub fn config(&self) -> &Config {
        &self.cfg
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
        // GH-19: a plan.approved or plan.saved supersedes the plan's stale
        // operator jobs before the event is routed (or rejected).
        self.clear_superseded_plan_jobs(&event)?;
        let Some(lane) = self
            .router
            .lane_for(&event.kind)
            .or_else(|| self.watchdog_fallback(&event.kind))
        else {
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

    /// GH-18: an unrouted `watchdog.stuck` still reaches the operator. When
    /// the kind is exactly `watchdog.stuck`, no configured route matched,
    /// and the config names a lane `operator` with no stage, that lane takes
    /// the event through the normal path. A staged or absent operator lane,
    /// or any other kind, leaves it to the "no route" rejection.
    fn watchdog_fallback(&self, kind: &str) -> Option<&str> {
        if kind != "watchdog.stuck" {
            return None;
        }
        self.cfg
            .lanes
            .iter()
            .find(|l| l.name == "operator" && l.stage.is_none())
            .map(|l| l.name.as_str())
    }

    /// GH-19: a `plan.approved` or `plan.saved` supersedes the plan's stale
    /// `plan.revise` and `plan.escalated` jobs on the stageless `operator`
    /// lane. A job is removed only if its archived original event is
    /// readable, is the job's own, and names the same plan; everything else
    /// (other plans, other lanes, other kinds) is left untouched. A replay
    /// of the triggering event clears nothing. When a running job is
    /// removed and queued jobs remain, the freed slot is filled through the
    /// normal scheduler.
    fn clear_superseded_plan_jobs(&self, event: &Event) -> Result<(), DispatchError> {
        if !matches!(event.kind.as_str(), "plan.approved" | "plan.saved") {
            return Ok(());
        }
        // The triggering event must name a plan.
        let Some(plan) = event
            .payload
            .get("plan")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        else {
            return Ok(());
        };
        // A replay of an already-processed event clears nothing.
        if self
            .inbox
            .processed_dir()
            .join(format!("event-{}.json", event.id))
            .exists()
        {
            return Ok(());
        }
        // Only a stageless operator lane is cleared.
        if !self
            .cfg
            .lanes
            .iter()
            .any(|l| l.name == "operator" && l.stage.is_none())
        {
            return Ok(());
        }
        let state = self.lanes.load("operator")?;
        let mut stale = Vec::new();
        for job in state
            .queued
            .iter()
            .chain(state.running.iter().map(|r| &r.job))
        {
            if !matches!(job.kind.as_str(), "plan.revise" | "plan.escalated") {
                continue;
            }
            // The job's original event, archived when it was routed.
            let file = self
                .inbox
                .processed_dir()
                .join(format!("event-{}.json", job.event_id));
            let Ok(orig) = self.inbox.read(&file) else {
                continue;
            };
            // The file must be this job's own event.
            if orig.id != job.event_id || orig.kind != job.kind {
                continue;
            }
            if orig.payload.get("plan").and_then(|v| v.as_str()) == Some(plan) {
                stale.push(job.event_id.clone());
            }
        }
        if stale.is_empty() {
            return Ok(());
        }
        let freed_slot = state
            .running
            .iter()
            .any(|r| stale.contains(&r.job.event_id));
        self.lanes.remove_jobs("operator", &stale)?;
        if freed_slot {
            // The freed slot is the event: the scheduler fills it.
            if let Some(first) = self.lanes.load("operator")?.queued.first() {
                self.inbox
                    .emit(&Event::job_queued("operator", &first.event_id))?;
            }
        }
        Ok(())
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

    /// A job took a slot. If its lane has a built-in stage, hand it to a
    /// worker as a work order: the dispatcher never runs the work itself,
    /// so a slow reviewer or coder cannot hold it. The worker reports back
    /// with events and `job.finished`.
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
            self.inbox.mark_processed(path)?;
            return Ok(Outcome::Announced {
                kind: event.kind.clone(),
            });
        };
        // The job's own event was archived when it was routed.
        let job_file = self
            .inbox
            .processed_dir()
            .join(format!("event-{}.json", c.event_id));
        let job = match self.inbox.read(&job_file) {
            Ok(j) => j,
            Err(e) => {
                // Nothing a worker could do: finish the job failed.
                self.inbox.emit(&Event::job_finished(
                    &c.lane,
                    &c.event_id,
                    FinishStatus::Failed,
                ))?;
                return self.reject(path, file, format!("cannot read the job's event: {e}"));
            }
        };
        let new = WorkQueue::new(&self.cfg.factory.state_root, &c.lane)
            .submit(stage, &job)
            .map_err(DispatchError::Machine)?;
        self.inbox.mark_processed(path)?;
        Ok(Outcome::Dispatched {
            lane: c.lane,
            event_id: c.event_id,
            stage,
            new,
        })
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

        // A new ticket without a named base starts from the fetched remote
        // base: fetch `[merge] remote`/`[merge] base` best effort in the
        // checkout and, when `<remote>/<base>` exists afterwards, start the
        // worktree and its branch from it. A fetch that fails (no such
        // remote, offline, or an unsafe configured ref) is not an error and
        // rejects nothing: the worktree falls back to the checkout's HEAD
        // and the record's base stays null. A named base is used as-is, and
        // a replay of an open ticket returned above without fetching.
        let base = match req.base.as_deref() {
            Some(named) => Some(named.to_owned()),
            None => {
                let remote = self.cfg.merge.remote();
                let base_ref = self.cfg.merge.base();
                if worktree::safe_arg("merge remote", remote).is_ok()
                    && worktree::safe_arg("merge base", base_ref).is_ok()
                {
                    // Best effort: a failed fetch is not an error.
                    let _ = git_ok(self.cfg.tools.git(), checkout, &["fetch", remote, base_ref]);
                    let tracking = format!("{remote}/{base_ref}");
                    let exists = git_ok(
                        self.cfg.tools.git(),
                        checkout,
                        &["rev-parse", "--verify", "--quiet", tracking.as_str()],
                    );
                    exists.then_some(tracking)
                } else {
                    None
                }
            }
        };

        let profile = self.record_machine_profile()?;
        let tools = WorktreeTools {
            git: self.cfg.tools.git().to_owned(),
            coworktree: profile.coworktree.clone(),
        };
        let wt_req = WorktreeRequest {
            checkout,
            path: &wt_path,
            branch: &branch,
            base: base.as_deref(),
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
                base: base.clone(),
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

    /// Apply a reloaded config: the state root cannot move (the inbox, the
    /// lane state and the control socket live there), everything else is
    /// taken over. The router and the lanes are rebuilt from the new
    /// config, and the lanes are reconciled, so a change that adds slots
    /// wakes the jobs left waiting.
    pub fn reload(&mut self, new: Config) -> Result<(), DispatchError> {
        if new.factory.state_root != self.cfg.factory.state_root {
            return Err(DispatchError::StateRootMoved(
                self.cfg.factory.state_root.clone(),
                new.factory.state_root,
            ));
        }
        self.cfg = new;
        self.router = Router::new(&self.cfg.routes);
        self.lanes.reconfigure(&self.cfg.lanes)?;
        self.reconcile()?;
        Ok(())
    }

    /// A `config.changed` event: re-read the config file, apply the hot
    /// changes, and report what waits for a restart. On any error the old
    /// config stays and the event is rejected with the reason.
    pub fn apply_config_changed(&mut self, path: &Path) -> Result<Option<Value>, String> {
        let reloaded = match crate::config_reload::reload(&self.cfg) {
            Ok(r) => r,
            Err(e) => {
                let _ = self.inbox.mark_rejected(path, &e);
                return Err(e);
            }
        };
        if let Err(e) = self.reload(reloaded.config) {
            let reason = e.to_string();
            let _ = self.inbox.mark_rejected(path, &reason);
            return Err(reason);
        }
        self.inbox.mark_processed(path).map_err(|e| e.to_string())?;
        Ok(Some(json!({
            "status": "reloaded",
            "pending_restart": reloaded.pending_restart,
            "factory": self.cfg.factory.name,
        })))
    }
}
