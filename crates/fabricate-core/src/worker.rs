//! Workers: the work runs outside the dispatcher (docs/workers.md).
//!
//! When a job is claimed on a lane with a built-in stage, the dispatcher
//! writes a **work order** to `state/work/<lane>/pending/` (by atomic
//! rename, like the inbox). A worker process (`fabricated work <lane>`)
//! claims it by renaming it into `active/` (only one worker can win that
//! rename), does the work, reports the result as an event plus
//! `job.finished`, and moves the order to `done/`. A worker takes no
//! writer lock: it only adds inbox files and its own order files. It
//! wakes on filesystem events, never on a timer.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::atomic::write_json_atomic;
use crate::config::{BacklogOrder, Config, DeployTarget, DeployTargetAdapter, MergeMethod, Stage};
use crate::event::Event;
use crate::forge::{
    forge_for, CiCheck, CiCheckOutcome, CiStatus, Forge, ForgeError, ListedIssue, RepoRef,
};
use crate::inbox::Inbox;
use crate::lanes::FinishStatus;
use crate::procinfo::ProcessId;
use crate::router::Router;
use crate::tickets::TicketReader;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkOrder {
    pub lane: String,
    pub stage: Stage,
    /// The job's own event (`plan.saved`, `plan.approved`, ...).
    pub job: Event,
}

/// What a worker did with one order. Also kept in `done/`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkReport {
    pub lane: String,
    pub event_id: String,
    pub stage: Stage,
    /// The event kind announced, or `error` when the stage could not run.
    pub result: String,
    pub detail: serde_json::Value,
}

/// Who took an order: `active/<event_id>.claim`, written by the worker right
/// after it wins the claim. The watchdog (`fabricated watchdog`, outside the
/// core) reads it to tell a dead worker from a slow one; its modification
/// time is when the order was taken. The core never reads a clock for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub worker: ProcessId,
}

/// Drops a worker's registration when the worker stops cleanly.
#[derive(Debug)]
pub struct WorkerGuard {
    path: PathBuf,
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[derive(Debug, Clone)]
pub struct WorkQueue {
    root: PathBuf,
    lane: String,
}

impl WorkQueue {
    pub fn new(state_root: &Path, lane: &str) -> Self {
        WorkQueue {
            root: state_root.join("state").join("work").join(lane),
            lane: lane.to_owned(),
        }
    }

    pub fn pending_dir(&self) -> PathBuf {
        self.root.join("pending")
    }
    fn dir(&self, name: &str) -> std::io::Result<PathBuf> {
        let d = self.root.join(name);
        fs::create_dir_all(&d)?;
        Ok(d)
    }
    fn file(job: &Event) -> String {
        format!("{}.json", job.id)
    }

    /// Queue an order for `job`. Returns false if it was already queued,
    /// taken or done (a replayed claim).
    pub fn submit(&self, stage: Stage, job: &Event) -> std::io::Result<bool> {
        let name = Self::file(job);
        for d in ["pending", "active", "done"] {
            if self.root.join(d).join(&name).exists() {
                return Ok(false);
            }
        }
        let tmp = self.dir("tmp")?.join(&name);
        let order = WorkOrder {
            lane: self.lane.clone(),
            stage,
            job: job.clone(),
        };
        write_json_atomic(&tmp, &order)?;
        fs::rename(&tmp, self.dir("pending")?.join(&name))?;
        Ok(true)
    }

    fn list(&self, d: &str) -> std::io::Result<Vec<PathBuf>> {
        let mut v: Vec<PathBuf> = match fs::read_dir(self.root.join(d)) {
            Ok(e) => e
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.extension().is_some_and(|x| x == "json")
                        && !p
                            .file_name()
                            .is_some_and(|n| n.to_string_lossy().starts_with('.'))
                })
                .collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        v.sort();
        Ok(v)
    }
    /// Orders waiting for a worker, oldest first.
    pub fn pending(&self) -> std::io::Result<Vec<PathBuf>> {
        self.list("pending")
    }
    /// Orders a worker has taken and not finished (a crashed worker leaves
    /// one here; `state` shows it).
    pub fn active(&self) -> std::io::Result<Vec<PathBuf>> {
        self.list("active")
    }
    pub fn done(&self) -> std::io::Result<Vec<PathBuf>> {
        self.list("done")
    }

    /// Take an order. `None` if another worker got it first.
    pub fn claim(&self, pending: &Path) -> std::io::Result<Option<(PathBuf, WorkOrder)>> {
        let Some(name) = pending.file_name() else {
            return Ok(None);
        };
        let active = self.dir("active")?.join(name);
        match fs::rename(pending, &active) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        }
        write_json_atomic(
            &Self::claim_path(&active),
            &Claim {
                worker: ProcessId::current(),
            },
        )?;
        let text = fs::read_to_string(&active)?;
        let order = serde_json::from_str(&text).map_err(std::io::Error::other)?;
        Ok(Some((active, order)))
    }

    fn workers_dir(&self) -> PathBuf {
        self.root.join("workers")
    }

    /// Record that this process is a worker for the lane, until the guard is
    /// dropped. `fabricated work` holds one for as long as it runs, so the
    /// outside watchdog can tell a lane with orders waiting and nobody
    /// working from one that is merely between orders. A worker that crashes
    /// leaves its record behind; the watchdog checks the process, not the
    /// record.
    pub fn register_worker(&self) -> std::io::Result<WorkerGuard> {
        let me = ProcessId::current();
        let path = self.dir("workers")?.join(format!("{}.json", me.pid));
        write_json_atomic(&path, &me)?;
        Ok(WorkerGuard { path })
    }

    /// Every worker on record for the lane, running or not.
    pub fn workers(&self) -> std::io::Result<Vec<ProcessId>> {
        let rd = match fs::read_dir(self.workers_dir()) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut out = Vec::new();
        for e in rd.filter_map(Result::ok) {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "json") {
                if let Ok(id) = fs::read_to_string(&p)
                    .map_err(std::io::Error::other)
                    .and_then(|t| {
                        serde_json::from_str::<ProcessId>(&t).map_err(std::io::Error::other)
                    })
                {
                    out.push(id);
                }
            }
        }
        out.sort_by_key(|i| i.pid);
        Ok(out)
    }

    /// Workers on record that are running, or might be (a recorded process
    /// whose start time is unknown counts: it cannot be told from a reused
    /// pid, and the watchdog must not call a lane unattended on a guess).
    pub fn running_workers(&self) -> std::io::Result<usize> {
        Ok(self
            .workers()?
            .iter()
            .filter(|w| w.liveness() != crate::procinfo::Liveness::Gone)
            .count())
    }

    fn claim_path(active: &Path) -> PathBuf {
        active.with_extension("claim")
    }

    /// Who took an active order, if it was recorded (an order taken by an
    /// older worker, or one whose worker died between the rename and the
    /// record, has none).
    pub fn claim_of(&self, active: &Path) -> std::io::Result<Option<Claim>> {
        match fs::read_to_string(Self::claim_path(active)) {
            Ok(t) => serde_json::from_str(&t)
                .map(Some)
                .map_err(std::io::Error::other),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Read an order file (active or pending).
    pub fn read_order(path: &Path) -> std::io::Result<WorkOrder> {
        let text = fs::read_to_string(path)?;
        serde_json::from_str(&text).map_err(std::io::Error::other)
    }

    /// Put a dead worker's active order back in `pending/`, and drop its
    /// claim, so a live worker takes it again (its job is still running in
    /// its lane slot, and finishes when the order does). `false` when there
    /// is nothing to do: the order is gone, or a report in `done/` says it
    /// was finished. Never call this for a worker that is alive.
    pub fn requeue(&self, active: &Path) -> std::io::Result<bool> {
        let Some(name) = active.file_name() else {
            return Ok(false);
        };
        if self.root.join("done").join(name).exists() {
            let _ = fs::remove_file(Self::claim_path(active));
            let _ = fs::remove_file(active);
            return Ok(false);
        }
        match fs::rename(active, self.dir("pending")?.join(name)) {
            Ok(()) => {
                let _ = fs::remove_file(Self::claim_path(active));
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Finish an order: keep the report in `done/`, drop the order and its
    /// claim.
    pub fn complete(&self, active: &Path, report: &WorkReport) -> std::io::Result<()> {
        let name = active.file_name().expect("order file");
        write_json_atomic(&self.dir("done")?.join(name), report)?;
        fs::remove_file(active)?;
        let _ = fs::remove_file(Self::claim_path(active));
        Ok(())
    }
}

/// Do every pending order on `lane`, oldest first, until none are left,
/// including orders that arrive while it works. Each is reported as its
/// result event and `job.finished`.
pub fn drain(cfg: &Config, lane: &str) -> std::io::Result<Vec<WorkReport>> {
    let q = WorkQueue::new(&cfg.factory.state_root, lane);
    let inbox = Inbox::open(&cfg.factory.state_root).map_err(std::io::Error::other)?;
    let mut reports = Vec::new();
    loop {
        let pending = q.pending()?;
        if pending.is_empty() {
            return Ok(reports);
        }
        for p in pending {
            let Some((active, order)) = q.claim(&p)? else {
                continue;
            };
            let report = run_order(cfg, &order);
            if report.result != "error" {
                let ev = Event::new(&report.result, "worker", report.detail.clone())
                    .map_err(std::io::Error::other)?;
                inbox.emit(&ev).map_err(std::io::Error::other)?;
            }
            let status = if report.result == "error" {
                FinishStatus::Failed
            } else {
                FinishStatus::Ok
            };
            inbox
                .emit(&Event::job_finished(lane, &order.job.id, status))
                .map_err(std::io::Error::other)?;
            q.complete(&active, &report)?;
            reports.push(report);
        }
    }
}

fn run_order(cfg: &Config, order: &WorkOrder) -> WorkReport {
    let (result, detail) = match run_stage(cfg, order.stage, &order.job) {
        Ok((kind, payload)) => (kind.to_owned(), payload),
        Err(reason) => ("error".to_owned(), json!({ "reason": reason })),
    };
    WorkReport {
        lane: order.lane.clone(),
        event_id: order.job.id.clone(),
        stage: order.stage,
        result,
        detail,
    }
}

/// Run a stage for the job's event. `Ok((kind, payload))` to announce,
/// or `Err(reason)` when it could not run.
pub fn run_stage(
    cfg: &Config,
    stage: Stage,
    job: &Event,
) -> Result<(&'static str, serde_json::Value), String> {
    // The issue source reads the issue from the forge; it reads no repo of
    // the factory's.
    if stage == Stage::IssueSource {
        return crate::issue_source::run(cfg, job);
    }
    // The wizard measures this machine; it reads no repo of the factory's.
    if stage == Stage::Wizard {
        return crate::wizard::run(cfg, job);
    }
    // A recipe run measures this machine; it reads no repo of the factory's.
    if stage == Stage::Recipe {
        return crate::recipe::run(cfg, job);
    }
    // The Plant Manager only gathers what the factory knows for a review.
    if stage == Stage::PlantManager {
        return crate::pm::run(cfg, job);
    }
    // A gate reads the ticket's worktree and decides; it is not autonomy.
    if stage == Stage::Gate {
        return crate::gate::run(cfg, job);
    }
    // The ci stage reads the pull request head's CI status from the forge;
    // it reads no repo of the factory's.
    if stage == Stage::Ci {
        return run_ci(cfg, job);
    }
    // The merge train queues approved pull requests, prepares the head of
    // the queue in its ticket worktree, and merges it only on a `ci.passed`
    // for the head's recorded SHA.
    if stage == Stage::MergeTrain {
        return run_merge_train(cfg, job);
    }
    // The backlog feeder lists the repo's open issues from the forge; it
    // reads no repo of the factory's.
    if stage == Stage::Backlog {
        return run_backlog(cfg, job);
    }
    // The qa stage reads the queued record from the state root; it reads
    // no repo of the factory's.
    if stage == Stage::Qa {
        return run_qa(cfg, job);
    }
    let checkout = cfg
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
    // Autonomy waits on readiness (RULES.md §11): coding and merging change
    // the repo, so they only run once the last audit was ready.
    if matches!(stage, Stage::Code | Stage::Merge) {
        if let crate::readiness::Autonomy::Off { reason } = crate::readiness::autonomy(cfg) {
            let kind = if stage == Stage::Code {
                "code.blocked"
            } else {
                "merge.blocked"
            };
            return Ok((
                kind,
                json!({
                    "stage": "readiness",
                    "plan": job.payload.get("plan"),
                    "ticket": job.payload.get("ticket"),
                    "reason": format!("autonomy is off: {reason}"),
                }),
            ));
        }
    }
    match stage {
        Stage::Planner => {
            let file = arg("file")?;
            let ticket = arg("ticket")?;
            let outcome =
                crate::planner::plan_spec(cfg, Path::new(&file)).map_err(|e| e.to_string())?;
            match outcome {
                crate::planner::PlannerOutcome::Saved {
                    spec,
                    name,
                    attempts,
                } => Ok((
                    "spec.saved",
                    json!({
                        "spec": spec,
                        "name": name,
                        "ticket": ticket,
                        "attempts": attempts,
                    }),
                )),
                crate::planner::PlannerOutcome::Escalated { attempts, findings } => Ok((
                    "spec.escalated",
                    json!({
                        "ticket": ticket,
                        "attempts": attempts,
                        "findings": findings,
                    }),
                )),
            }
        }
        Stage::SpecLint => {
            let rel = arg("spec")?;
            let p = crate::grill::repo_path(checkout, &rel)?;
            let text =
                std::fs::read_to_string(&p).map_err(|e| format!("cannot read spec {rel}: {e}"))?;
            let spec = crate::spec::Spec::parse(&text);
            let findings = crate::spec::lint(&spec, &cfg.specs.limits());
            let mut payload = json!({ "spec": rel, "name": spec.name, "findings": findings });
            if let Some(ticket) = job.payload.get("ticket").and_then(|v| v.as_str()) {
                payload["ticket"] = json!(ticket);
            }
            Ok((
                if findings.is_empty() {
                    "spec.linted"
                } else {
                    "spec.rejected"
                },
                payload,
            ))
        }
        Stage::PlanWriter => {
            // A `plan.revise` (a failed grill round) is revised in place by
            // the plan writer, with the reviewer's objections, and re-saved
            // as `plan.saved` (GH-15). A `spec.linted` writes a fresh plan.
            if job.kind == "plan.revise" {
                let plan = arg("plan")?;
                let objections = job
                    .payload
                    .get("objections")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|o| o.as_str().map(str::to_owned))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let ticket = job
                    .payload
                    .get("ticket")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                let spec = job
                    .payload
                    .get("spec")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                let outcome = crate::planwriter::revise_plan(cfg, &plan, &objections)
                    .map_err(|e| e.to_string())?;
                match outcome {
                    crate::planwriter::PlanWriterOutcome::Saved {
                        plan,
                        name,
                        attempts,
                    } => {
                        let mut payload = json!({
                            "plan": plan,
                            "name": name,
                            "attempts": attempts,
                        });
                        if let Some(t) = ticket {
                            payload["ticket"] = json!(t);
                        }
                        Ok(("plan.saved", payload))
                    }
                    crate::planwriter::PlanWriterOutcome::Escalated { attempts, findings } => {
                        let mut payload = json!({
                            "plan": plan,
                            "attempts": attempts,
                            "findings": findings,
                        });
                        if let Some(t) = ticket {
                            payload["ticket"] = json!(t);
                        }
                        if let Some(s) = spec {
                            payload["spec"] = json!(s);
                        }
                        Ok(("plan.write.escalated", payload))
                    }
                }
            } else {
                let spec = arg("spec")?;
                let ticket = arg("ticket")?;
                let outcome = crate::planwriter::write_plan(cfg, &spec, &ticket)
                    .map_err(|e| e.to_string())?;
                match outcome {
                    crate::planwriter::PlanWriterOutcome::Saved {
                        plan,
                        name,
                        attempts,
                    } => Ok((
                        "plan.saved",
                        json!({
                            "plan": plan,
                            "name": name,
                            "ticket": ticket,
                            "attempts": attempts,
                        }),
                    )),
                    crate::planwriter::PlanWriterOutcome::Escalated { attempts, findings } => Ok((
                        "plan.write.escalated",
                        json!({
                            "ticket": ticket,
                            "spec": spec,
                            "attempts": attempts,
                            "findings": findings,
                        }),
                    )),
                }
            }
        }
        Stage::Grill => {
            let rel = arg("plan")?;
            let specs_dir = cfg.specs.dir();
            let report = crate::grill::grill_plan(&crate::grill::GrillInput {
                checkout,
                state_root: &cfg.factory.state_root,
                specs_dir: &specs_dir,
                plan: &rel,
                event_id: &job.id,
                limits: cfg.specs.limits(),
                grill: &cfg.grill,
            })
            .map_err(|e| e.to_string())?;
            let mut payload = json!({
                "plan": rel,
                "spec": report.record.spec,
                "name": report.record.name,
                "status": report.record.status,
                "failed_rounds": report.record.failed_rounds,
            });
            // The plan events name the ticket, so the ticket's status tracks
            // the plan: the job payload's `ticket`, else the plan's
            // `Ticket:` line. A plan that names no ticket still grills; its
            // events just carry no ticket.
            let ticket = job
                .payload
                .get("ticket")
                .and_then(|v| v.as_str())
                .map(str::to_owned)
                .or_else(|| {
                    let text =
                        fs::read_to_string(crate::grill::repo_path(checkout, &rel).ok()?).ok()?;
                    let (body, _) = crate::grill::plan_history(&text);
                    crate::grill::header(body, "Ticket").map(str::to_owned)
                })
                .filter(|t| !t.is_empty());
            if let Some(ticket) = ticket {
                payload["ticket"] = json!(ticket);
            }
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
        Stage::Readiness => crate::readiness::run(cfg, job),
        Stage::IssueSource
        | Stage::Wizard
        | Stage::Gate
        | Stage::Recipe
        | Stage::PlantManager
        | Stage::Ci
        | Stage::MergeTrain
        | Stage::Backlog
        | Stage::Qa => {
            unreachable!("handled before the repo is read")
        }
        Stage::Merge => {
            let forge = crate::forge::forge_for(cfg).map_err(|e| e.to_string())?;
            crate::merge::merge(cfg, job, &*forge)
        }
        Stage::Code => crate::coder::code(&crate::coder::CodeInput {
            checkout,
            state_root: &cfg.factory.state_root,
            job,
            coder: &cfg.coder,
            hooks: &cfg.hooks,
        }),
    }
}

/// The `ci` stage (docs/ci-module.md): read the pull request head's CI
/// status through the forge and announce exactly one `ci.*` event. It reads
/// no repo of the factory's. Off by default: when `[ci] enabled` is false it
/// makes no forge call, announces nothing and changes no state.
fn run_ci(cfg: &Config, job: &Event) -> Result<(&'static str, serde_json::Value), String> {
    if !cfg.ci.enabled {
        return Err("the `ci` stage is off: set `[ci] enabled` in fabricate.toml".to_owned());
    }
    let ticket = job
        .payload
        .get("ticket")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .ok_or_else(|| format!("`{}` payload needs `ticket`", job.kind))?;
    let commit = job
        .payload
        .get("commit")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .ok_or_else(|| format!("`{}` payload needs `commit`", job.kind))?;
    let number = job
        .payload
        .get("number")
        .cloned()
        .ok_or_else(|| format!("`{}` payload needs `number`", job.kind))?;
    let repo = RepoRef::from_config(cfg).ok_or("no [repo] is configured")?;
    let forge = forge_for(cfg).map_err(|e| e.to_string())?;
    // Every announced event carries the ticket, number and commit.
    let base = json!({ "ticket": &ticket, "number": &number, "commit": &commit });
    match forge.ci_status(&repo, &commit) {
        // No checks reported yet (the `None` fold) or still running.
        Ok(CiStatus::Pending) | Ok(CiStatus::None) => Ok(("ci.pending", base)),
        Ok(CiStatus::Passed) => {
            // `[ci] required`: the fold passed, but `ci.passed` is
            // announced only if every required name is present with
            // outcome `passed`, matched exactly.
            if !cfg.ci.required.is_empty() {
                let checks = match forge.ci_checks(&repo, &commit) {
                    Ok(checks) => checks,
                    // The fold just read the same two calls successfully;
                    // a failure here keeps the plain `ci.passed` shape.
                    Err(_) => return Ok(("ci.passed", base)),
                };
                let missing: Vec<&str> = cfg
                    .ci
                    .required
                    .iter()
                    .map(String::as_str)
                    .filter(|name| !checks.iter().any(|c| c.name.as_str() == *name))
                    .collect();
                if !missing.is_empty() {
                    // A required check has not reported yet: pending, so a
                    // later `ci.requested` or `pr.updated` re-reads it.
                    let mut payload = base.clone();
                    payload["missing"] = json!(missing);
                    return Ok(("ci.pending", payload));
                }
                let pending = cfg.ci.required.iter().any(|name| {
                    checks
                        .iter()
                        .find(|c| c.name == *name)
                        .is_some_and(|c| c.outcome != CiCheckOutcome::Passed)
                });
                if pending {
                    return Ok(("ci.pending", base));
                }
            }
            Ok(("ci.passed", base))
        }
        Ok(CiStatus::Failed { failing }) => {
            // A `Failed` fold whose check runs include a `timed_out`
            // conclusion announces `ci.timed_out` instead of `ci.failed`,
            // naming the timed-out checks and the other failing ones.
            let timed_out: Vec<CiCheck> = match forge.ci_checks(&repo, &commit) {
                Ok(checks) => checks
                    .into_iter()
                    .filter(|c| c.outcome == CiCheckOutcome::TimedOut)
                    .map(|c| CiCheck {
                        name: c.name,
                        url: c.url,
                    })
                    .collect(),
                // The fold just read the same two calls successfully; a
                // failure here keeps the plain `ci.failed` shape.
                Err(_) => Vec::new(),
            };
            if timed_out.is_empty() {
                let mut payload = base.clone();
                payload["failing"] = json!(failing);
                Ok(("ci.failed", payload))
            } else {
                let mut payload = base.clone();
                payload["timed_out"] = json!(timed_out);
                payload["failing"] = json!(failing
                    .into_iter()
                    .filter(|c| { !timed_out.iter().any(|t| t.name == c.name && t.url == c.url) })
                    .collect::<Vec<_>>());
                Ok(("ci.timed_out", payload))
            }
        }
        // The forge refused the read (401/403): reported, not retried with
        // another credential.
        Err(ForgeError::Refused(reason)) => {
            let mut payload = base.clone();
            payload["refused"] = json!(true);
            payload["reason"] = json!(reason);
            Ok(("ci.failed", payload))
        }
        Err(e) => Err(e.to_string()),
    }
}

/// The `backlog` feeder stage (docs/webhook.md): on a `backlog.check` it
/// lists the repo's open issues through `Forge::list_issues`, orders them
/// by `[backlog] order`, skips the issues already taken, picks the first
/// left, emits `forge.issue.opened` for it to the inbox directly, and
/// announces `backlog.picked` with its `number` and `title`. It reads no
/// repo of the factory's. Off by default: when `[backlog] enabled` is false
/// it makes no forge call, emits nothing and announces `backlog.disabled`.
/// A forge refusal or failure fails the job with the scrubbed reason (the
/// forge already scrubs the token) and emits no `forge.issue.opened`. One
/// pick per `backlog.check`, no timers, no polling (RULES.md §1, §5).
fn run_backlog(cfg: &Config, job: &Event) -> Result<(&'static str, serde_json::Value), String> {
    if job.kind != "backlog.check" {
        return Err(format!(
            "the backlog stage runs on `backlog.check`, not `{}`",
            job.kind
        ));
    }
    // Off by default: no forge call, nothing emitted.
    if !cfg.backlog.enabled() {
        return Ok(("backlog.disabled", json!({})));
    }
    let repo = RepoRef::from_config(cfg).ok_or("no [repo] is configured")?;
    let forge = forge_for(cfg).map_err(|e| e.to_string())?;
    // A refusal or any other failure fails the job with the scrubbed
    // reason and emits no `forge.issue.opened`.
    let mut issues = forge
        .list_issues(&repo, cfg.backlog.label())
        .map_err(|e| match e {
            ForgeError::Refused(reason) => reason,
            other => other.to_string(),
        })?;
    // Order the candidates by `[backlog] order`; ties by oldest first, then
    // by number, so the order is deterministic.
    issues.sort_by(|a, b| match cfg.backlog.order() {
        BacklogOrder::Oldest => a
            .created_at
            .cmp(&b.created_at)
            .then(a.number.cmp(&b.number)),
        BacklogOrder::Newest => b
            .created_at
            .cmp(&a.created_at)
            .then(a.number.cmp(&b.number)),
        BacklogOrder::Milestone => backlog_milestone_key(a).cmp(&backlog_milestone_key(b)),
    });
    let inbox = Inbox::open(&cfg.factory.state_root).map_err(|e| e.to_string())?;
    // Skip the issues already taken; pick the first left.
    match issues
        .iter()
        .find(|i| !backlog_issue_taken(cfg, &inbox, i.number))
    {
        Some(issue) => {
            // The pick goes to the inbox directly: the operator's
            // `forge.issue.opened` route sends it to the `issue-source`
            // lane.
            let ev = Event::new(
                "forge.issue.opened",
                "backlog",
                json!({
                    "number": issue.number,
                    "title": &issue.title,
                    "repo": format!("{}/{}", repo.owner, repo.name),
                }),
            )
            .map_err(|e| e.to_string())?;
            inbox.emit(&ev).map_err(|e| e.to_string())?;
            Ok((
                "backlog.picked",
                json!({ "number": issue.number, "title": &issue.title }),
            ))
        }
        None => Ok(("backlog.empty", json!({}))),
    }
}

/// The qa lane's slots: from `<state_root>/state/lanes/<lane>.json` when
/// the lane file is recorded (read-only, no lock), else the configured
/// lane's slots, else 1.
pub(crate) fn qa_lane_slots(cfg: &Config, state_root: &Path) -> u32 {
    let Some(lane) = cfg.lanes.iter().find(|l| l.stage == Some(Stage::Qa)) else {
        return 1;
    };
    let reader = crate::lanes::LaneReader::new(state_root, &cfg.lanes);
    match reader.load(&lane.name) {
        Ok(state) => state.slots,
        Err(_) => lane.slots,
    }
}

/// The slot of the run `record` is in, if it is running: the record's own
/// slot when it is running, else the slot of the run it shares.
fn qa_run_slot(state_root: &Path, record: &crate::qa::QaRecord) -> Option<u32> {
    if record.state == crate::qa::QaState::Running {
        return record.slot;
    }
    let shared = record.shared_with.as_deref()?;
    let run = crate::qa::read_record(state_root, shared).ok()?;
    match run.state {
        crate::qa::QaState::Running => run.slot,
        crate::qa::QaState::Queued | crate::qa::QaState::Passed | crate::qa::QaState::Failed => {
            None
        }
    }
}

/// The `qa` stage (docs/workers.md): on a `land.requested` or a
/// `qa.requested` it reads the record named by the event's `request_id`
/// from `<state_root>/state/qa/<request_id>.json`, re-runs the scheduler
/// over every record on disk (deduplicating identical runs and starting
/// any queued record — including a held background record — whose slot is
/// free), runs the local CI runner over every started `ci` run
/// (`crate::qa::run_started`; a no-op when the `[repo] checkout` is not a
/// git repository), and announces from the record and slot captured
/// before the runner ran, so the announcements keep today's payload
/// rules: for `land.requested`, `land.queued` with at least `request_id`,
/// plus `slot` when that record is running and `shared_with` when it was
/// deduplicated; for `qa.requested`, `qa.started` with `request_id` and
/// `slot` when that record (or the run it shares) is running, otherwise
/// `qa.deferred` with `request_id`, so the job succeeds and the record
/// stays queued. A record that is already running (a re-claim) announces
/// as running. `job.finished` is a scheduler kind that is never routed to
/// a lane, so a freed QA slot is picked up on the next qa-stage claim.
/// Any other kind fails the job, and a missing or non-string
/// `request_id`, or a missing, invalid or path-traversal record, fails
/// the job with that error. No timers, no polling (RULES.md §1, §5).
fn run_qa(cfg: &Config, job: &Event) -> Result<(&'static str, serde_json::Value), String> {
    if job.kind != crate::qa::LAND_REQUESTED && job.kind != crate::qa::QA_REQUESTED {
        return Err(format!(
            "the qa stage runs on `land.requested` or `qa.requested`, not `{}`",
            job.kind
        ));
    }
    let request_id = job
        .payload
        .get("request_id")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .ok_or_else(|| format!("`{}` payload needs `request_id`", job.kind))?;
    let state_root = &cfg.factory.state_root;
    // The record must exist and be readable before the scheduler runs.
    crate::qa::read_record(state_root, &request_id)?;
    // Re-run the scheduler over every record on disk: it starts any queued
    // record (including a held background record) whose slot is free. No
    // timers, no polling (RULES.md §1, §5).
    crate::qa::schedule_qa(state_root, &cfg.qa, qa_lane_slots(cfg, state_root))
        .map_err(|e| e.to_string())?;
    // Capture the claimed record and its slot before the runner runs: the
    // announcement is chosen from the state the record was in when it was
    // claimed, not from what the runner leaves behind.
    let record = crate::qa::read_record(state_root, &request_id)?;
    let slot = qa_run_slot(state_root, &record);
    // Run every started `ci` run to completion (a no-op when the `[repo]
    // checkout` is not a git repository).
    crate::qa::run_started(cfg).map_err(|e| e.to_string())?;
    if job.kind == crate::qa::LAND_REQUESTED {
        let mut payload = json!({ "request_id": record.request_id });
        if record.state == crate::qa::QaState::Running {
            if let Some(slot) = record.slot {
                payload["slot"] = json!(slot);
            }
        }
        if let Some(shared) = &record.shared_with {
            payload["shared_with"] = json!(shared);
        }
        Ok(("land.queued", payload))
    } else {
        match slot {
            Some(slot) => Ok((
                "qa.started",
                json!({ "request_id": record.request_id, "slot": slot }),
            )),
            None => Ok(("qa.deferred", json!({ "request_id": record.request_id }))),
        }
    }
}

/// The `milestone` order's sort key: issues with a milestone first, by
/// milestone due date, issues without a due date after those with one,
/// then issues without a milestone; ties by oldest first, then by number.
fn backlog_milestone_key(i: &ListedIssue) -> (u8, String, String, u64) {
    match (i.milestone.as_ref(), i.milestone_due.as_ref()) {
        (Some(_), Some(due)) => (0, due.clone(), i.created_at.clone(), i.number),
        (Some(_), None) => (1, String::new(), i.created_at.clone(), i.number),
        (None, _) => (2, String::new(), i.created_at.clone(), i.number),
    }
}

/// Whether issue `n` is already taken: its issue file
/// (`<state_root>/issues/<n>.md`) exists, a `GH-<n>` ticket record exists,
/// or the inbox history (pending or processed) holds an event that names
/// it. Unreadable state counts as not taken.
fn backlog_issue_taken(cfg: &Config, inbox: &Inbox, n: u64) -> bool {
    if cfg
        .factory
        .state_root
        .join("issues")
        .join(format!("{n}.md"))
        .exists()
    {
        return true;
    }
    let ticket = format!("GH-{n}");
    if TicketReader::new(&cfg.factory.state_root)
        .get(&ticket)
        .is_ok_and(|rec| rec.is_some())
    {
        return true;
    }
    let Ok(history) = inbox.history() else {
        return false;
    };
    history.iter().any(|e| {
        (e.kind == "issue.fetched" && e.payload.get("issue") == Some(&json!(n)))
            || (e.kind == "ticket.opened" && e.payload.get("ticket") == Some(&json!(ticket)))
            || (e.kind == "pr.opened" && e.payload.get("ticket") == Some(&json!(ticket)))
            || (e.kind == "forge.issue.opened" && e.payload.get("number") == Some(&json!(n)))
            || (e.kind == "backlog.picked" && e.payload.get("number") == Some(&json!(n)))
    })
}

/// One approved pull request in the merge train's queue
/// (`state/merge-train/queue.json`), in queue order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct QueueEntry {
    ticket: String,
    number: u64,
    /// The head commit, when the approval named one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commit: Option<String>,
}

/// The merge train's queue: `<state_root>/state/merge-train/queue.json`.
fn train_queue_path(cfg: &Config) -> PathBuf {
    cfg.factory
        .state_root
        .join("state")
        .join("merge-train")
        .join("queue.json")
}

/// The queue, empty when the file is absent.
fn train_queue(cfg: &Config) -> Result<Vec<QueueEntry>, String> {
    let path = train_queue_path(cfg);
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|e| format!("cannot read the merge-train queue {}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!(
            "cannot read the merge-train queue {}: {e}",
            path.display()
        )),
    }
}

/// Save the queue by atomic write, in queue order.
fn save_train_queue(cfg: &Config, queue: &Vec<QueueEntry>) -> Result<(), String> {
    let path = train_queue_path(cfg);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    write_json_atomic(&path, queue).map_err(|e| e.to_string())
}

/// The `merge-train` stage (docs/merge.md): a serialised queue of approved
/// pull requests in `state/merge-train/queue.json`, advanced one at a time,
/// in queue order.
///
/// On a `pm.approved` the pull request enters the queue (keyed by its
/// number, never twice). When `[merge] auto_merge` is on and it is the head
/// of the queue, the stage prepares it in the ticket's worktree — fetch the
/// base, update the branch onto it (rebase, the default, or merge per
/// `[merge] method`), push it with `--force-with-lease`, and record the new
/// head SHA on the queue entry — and announces `ci.requested` with it, with
/// no merge call yet. When `auto_merge` is off, or the pull request is not
/// the head, the stage only records the position and announces
/// `merge.train.queued`, making no git, forge or merge call.
///
/// The stage also runs on `ci.passed`, `ci.failed` and `ci.timed_out`
/// (routed to the merge-train lane). A `ci.passed` for the head's recorded
/// SHA merges the head through `Forge::merge_pr` with `[merge] method`,
/// removes it from the queue, closes its linked issue when its ticket is
/// `GH-<n>` with `<n>` a positive integer (any other ticket makes no forge
/// call; a failed close is recorded in
/// `state/merge-train/close-failed/<number>.json` and never undoes the
/// merge or stops the queue), runs the optional `[deploy]` hook in the
/// `[repo]` checkout (its scrubbed output is recorded in
/// `state/merge-train/deploy/<number>.json` and announced as `deploy.done`
/// or `deploy.failed` to the inbox directly, leaving the announced result
/// unchanged) and announces `pr.merged`; a `ci.failed` or a `ci.timed_out`
/// for the head drops it, the `failed.json` reason naming the failing or
/// the timed-out checks. A `ci.passed`, a `ci.failed` or a `ci.timed_out`
/// for another pull request or another SHA changes nothing and announces
/// `merge.train.queued` for the head (`merge.train.idle` when the queue is
/// empty).
///
/// The stage also runs on `land.passed` and `land.failed` (routed to the
/// merge-train lane), the finished `mode=land` QA run's verdict. They carry
/// `request_id`, `commit` and `ref` (and `excerpt` on failure), not
/// `ticket`/`number`, so they are handled before the `ticket`/`number`
/// payload requirement. The stage resolves the pull request the verdict is
/// about by the land `ref` — the PR head branch `fabricate/<ticket>` —
/// through `RepoRef::from_config`, `forge_for` and `Forge::find_open`.
/// With no `ref` (patch-only) or a `ref` naming no open pull request
/// (including an unresolvable forge) the verdict is **held**, not queued:
/// it is written atomically to
/// `state/merge-train/land/held/<request_id>.json` with `request_id`,
/// `ref`, `commit`, `verdict` (`"pass"`/`"fail"`) and `excerpt` when
/// present. With an open pull request whose number is not in the queue (not
/// yet queued by `pm.approved`) or is queued behind the head the verdict is
/// **recorded**, not acted on: it is written atomically to
/// `state/merge-train/land/<number>.json` with `number`, `request_id`,
/// `ref`, `commit`, `verdict` and `excerpt` when present (a later verdict
/// for the same pull request replaces it). In both cases there is no queue
/// change or addition and no merge call, and the stage announces
/// `merge.train.queued` for the current head (`ticket`, `number`,
/// `position` 1) or `merge.train.idle` when the queue is empty;
/// `pm.approved` is never bypassed. When the open pull request is the head,
/// a `land.passed` whose `commit` exactly equals the head's recorded SHA
/// (both present and equal) merges the head exactly as a matching
/// `ci.passed` does, and a `land.failed` with a matching SHA drops it
/// exactly as a matching `ci.failed` does (the `failed.json` reason naming
/// `land.failed` and the excerpt); otherwise (a different SHA, or the head
/// has no recorded SHA yet) the verdict is recorded in
/// `state/merge-train/land/<number>.json` and the head is neither merged
/// nor dropped, announcing `merge.train.queued` for the head.
///
/// Whenever the stage prepares a head and records its new SHA — on
/// `pm.approved` when the approved pull request is the head, and in
/// `advance` when the next head is prepared — it then looks for that head's
/// `state/merge-train/land/<number>.json`: a recorded `verdict` `"pass"`
/// whose recorded `commit` exactly equals the newly recorded SHA merges the
/// head as a matching `ci.passed` would and continues with the resulting
/// announcement, a recorded `verdict` `"fail"` with a matching commit drops
/// it as a matching `ci.failed` would and continues, and a recorded
/// `commit` that differs (the rebase or merge onto the latest base changed
/// the SHA, or the land ran on another commit) leaves the earlier verdict
/// recorded and the head neither merged nor dropped, announcing
/// `ci.requested` with the new SHA — there is no automatic re-run of
/// `/land`. An applied (merged or dropped) recorded verdict is removed from
/// `state/merge-train/land/`.
///
/// After a head is merged or dropped the stage prepares the new head in the
/// same run and announces its `ci.requested`, so the queue keeps moving
/// without another approval; when nothing is left it announces the outcome
/// of the head that just finished (`pr.merged` or `merge.train.failed`). A
/// rebase or merge conflict (aborted, worktree left clean), a `ci.failed`
/// or a `ci.timed_out` for the head, or a refused or otherwise failed merge
/// drops the head, records it in `state/merge-train/failed.json` with its
/// `reason`, and announces `merge.train.failed` (`refused: true` for a
/// refusal) — unless a next head was prepared, in which case that head's
/// `ci.requested` is announced and the failure is kept in `failed.json`. A refusal is not
/// retried with another credential and the token is never logged. The
/// deploy hook runs only after a successful merge: a failed or timed-out
/// hook never undoes the merge or stops the queue, and a dropped head never
/// runs it or closes an issue.
///
/// After the deploy hook the stage syncs the `[repo]` checkout to the
/// merged base — `git fetch <remote> <base>` and
/// `git merge --ff-only <remote>/<base>` in the checkout, fast-forward
/// only, with `<remote>` the `[merge] remote` (default `origin`) and
/// `<base>` the `[merge] base` (default `main`) — writing `checkout.synced`
/// (with `commit` the checkout's new HEAD SHA and `updated` whether it
/// moved) or, when the checkout cannot be fast-forwarded,
/// `checkout.sync.failed` (with the scrubbed `reason`), both to the inbox
/// directly and unrouted. A failed sync leaves the checkout exactly as it
/// was, never undoes the merge, never stops the queue and never changes the
/// announced result, and a dropped head never syncs the checkout.
///
/// After the checkout sync the stage wakes the backlog feeder: when
/// `[backlog] enabled` and a `backlog.check` route is configured, it emits
/// `backlog.check` to the inbox directly (an empty payload, unrouted in
/// this slice: the operator's route sends it to the `backlog` lane).
/// Otherwise it emits nothing. A dropped head never wakes the feeder, and
/// the announced result (`pr.merged` or the next head's `ci.requested`) is
/// unchanged. No timers, no polling (RULES.md §1, §5).
fn run_merge_train(cfg: &Config, job: &Event) -> Result<(&'static str, serde_json::Value), String> {
    // `land.passed` and `land.failed` carry `request_id`, `commit`, `ref`
    // (and `excerpt` on failure), not `ticket`/`number`: handle them
    // before the `ticket`/`number` payload requirement.
    if job.kind == "land.passed" || job.kind == "land.failed" {
        return handle_land_verdict(cfg, job);
    }
    let ticket = job
        .payload
        .get("ticket")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .ok_or_else(|| format!("`{}` payload needs `ticket`", job.kind))?;
    let number = job
        .payload
        .get("number")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| format!("`{}` payload needs `number`", job.kind))?;
    let commit = job
        .payload
        .get("commit")
        .and_then(|v| v.as_str())
        .map(str::to_owned);

    match job.kind.as_str() {
        "pm.approved" => {
            // The pull request enters the queue, keyed by its number, never
            // twice.
            let mut queue = train_queue(cfg)?;
            if !queue.iter().any(|e| e.number == number) {
                queue.push(QueueEntry {
                    ticket: ticket.clone(),
                    number,
                    commit: commit.clone(),
                });
            }
            save_train_queue(cfg, &queue)?;
            let position = queue
                .iter()
                .position(|e| e.number == number)
                .map(|i| i + 1)
                .unwrap();
            // Only the head of the queue is prepared, and only when
            // auto_merge is on: otherwise the position is recorded and a
            // person merges.
            if !cfg.merge.auto_merge() || position != 1 {
                return Ok((
                    "merge.train.queued",
                    json!({ "ticket": &ticket, "number": number, "position": position }),
                ));
            }
            // The head, and auto_merge is on: prepare it onto the latest
            // base and ask for CI, with no merge call yet.
            let head = queue[0].clone();
            match prepare_head(cfg, &head) {
                Ok(sha) => {
                    queue[0].commit = Some(sha.clone());
                    save_train_queue(cfg, &queue)?;
                    // The head's new SHA is recorded: apply a recorded land
                    // verdict for it, when one matches the new SHA.
                    let head = queue[0].clone();
                    apply_recorded_land_verdict(cfg, &head, &sha, queue)
                }
                Err((reason, refused)) => drop_and_advance(cfg, head, reason, refused),
            }
        }
        "ci.passed" | "ci.failed" | "ci.timed_out" => {
            let queue = train_queue(cfg)?;
            let Some(head) = queue.first().cloned() else {
                // The queue is empty: nothing to act on.
                return Ok((
                    "merge.train.idle",
                    json!({ "ticket": &ticket, "number": number, "commit": commit.as_ref() }),
                ));
            };
            // Only a result for the head's own recorded SHA acts on the
            // head; anything else (another pull request, another SHA)
            // changes nothing.
            if head.number != number || head.commit.as_deref() != commit.as_deref() {
                return Ok((
                    "merge.train.queued",
                    json!({ "ticket": &head.ticket, "number": head.number, "position": 1 }),
                ));
            }
            if job.kind == "ci.passed" {
                // The head is green: merge it.
                let repo = RepoRef::from_config(cfg).ok_or("no [repo] is configured")?;
                let forge = forge_for(cfg).map_err(|e| e.to_string())?;
                merge_head(cfg, &*forge, &repo, head, queue)
            } else {
                // A `ci.failed` or a `ci.timed_out` for the head: drop it,
                // the reason naming the failing or the timed-out checks.
                let reason = if job.kind == "ci.timed_out" {
                    ci_timed_out_reason(job)
                } else {
                    ci_failure_reason(job)
                };
                drop_and_advance(cfg, head, reason, false)
            }
        }
        other => Err(format!("`{other}` is not handled by the merge-train stage")),
    }
}

/// The recorded land verdict for pull request `number`:
/// `<state_root>/state/merge-train/land/<number>.json`.
fn land_verdict_path(cfg: &Config, number: u64) -> PathBuf {
    cfg.factory
        .state_root
        .join("state")
        .join("merge-train")
        .join("land")
        .join(format!("{number}.json"))
}

/// Record a land verdict for pull request `number`, atomically, in
/// `state/merge-train/land/<number>.json`, with `number`, `request_id`,
/// `ref`, `commit`, `verdict` and `excerpt` when present. A later verdict
/// for the same pull request replaces it.
fn record_land_verdict(
    cfg: &Config,
    number: u64,
    request_id: &str,
    r#ref: Option<&str>,
    commit: Option<&str>,
    verdict: &str,
    excerpt: Option<&str>,
) -> Result<(), String> {
    let mut record = json!({
        "number": number,
        "request_id": request_id,
        "ref": r#ref,
        "commit": commit,
        "verdict": verdict,
    });
    if let Some(e) = excerpt {
        record["excerpt"] = json!(e);
    }
    let path = land_verdict_path(cfg, number);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    write_json_atomic(&path, &record).map_err(|e| e.to_string())
}

/// Hold a land verdict that names no open pull request (no `ref`, or a
/// `ref` naming no open PR), atomically, in
/// `state/merge-train/land/held/<request_id>.json`, with `request_id`,
/// `ref`, `commit`, `verdict` and `excerpt` when present. The verdict is
/// not queued and no merge call is made; the stage announces the current
/// head (`merge.train.queued`) or `merge.train.idle` when the queue is
/// empty.
fn hold_land_verdict(
    cfg: &Config,
    request_id: &str,
    r#ref: Option<&str>,
    commit: Option<&str>,
    verdict: &str,
    excerpt: Option<&str>,
) -> Result<(&'static str, serde_json::Value), String> {
    let mut record = json!({
        "request_id": request_id,
        "ref": r#ref,
        "commit": commit,
        "verdict": verdict,
    });
    if let Some(e) = excerpt {
        record["excerpt"] = json!(e);
    }
    let path = cfg
        .factory
        .state_root
        .join("state")
        .join("merge-train")
        .join("land")
        .join("held")
        .join(format!("{request_id}.json"));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    write_json_atomic(&path, &record).map_err(|e| e.to_string())?;
    announce_head_or_idle(cfg)
}

/// Announce `merge.train.queued` for the current head (`ticket`, `number`,
/// `position` 1), or `merge.train.idle` when the queue is empty.
fn announce_head_or_idle(cfg: &Config) -> Result<(&'static str, serde_json::Value), String> {
    let queue = train_queue(cfg)?;
    match queue.first() {
        Some(head) => Ok((
            "merge.train.queued",
            json!({ "ticket": &head.ticket, "number": head.number, "position": 1 }),
        )),
        None => Ok(("merge.train.idle", json!({}))),
    }
}

/// The finished `mode=land` QA run's verdict (`land.passed` or
/// `land.failed`): resolve the pull request the verdict is about by the
/// land `ref` (the PR head branch `fabricate/<ticket>`) through
/// `RepoRef::from_config`, `forge_for` and `Forge::find_open`, and hold,
/// record or act on it. The verdict carries `request_id`, `commit` and
/// `ref` (and `excerpt` on failure), not `ticket`/`number`.
fn handle_land_verdict(
    cfg: &Config,
    job: &Event,
) -> Result<(&'static str, serde_json::Value), String> {
    let request_id = job
        .payload
        .get("request_id")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .ok_or_else(|| format!("`{}` payload needs `request_id`", job.kind))?;
    let commit = job
        .payload
        .get("commit")
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    let r#ref = job
        .payload
        .get("ref")
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    let excerpt = job
        .payload
        .get("excerpt")
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    let verdict = if job.kind == "land.passed" {
        "pass"
    } else {
        "fail"
    };

    // Resolve the pull request the verdict is about by the land `ref`
    // (the PR head branch `fabricate/<ticket>`). With no `ref`
    // (patch-only) or a `ref` naming no open pull request (including an
    // unresolvable forge) the verdict is held, not queued.
    let pr_number = match r#ref.as_deref() {
        None => None,
        Some(r#ref) => match RepoRef::from_config(cfg) {
            None => None,
            Some(repo) => match forge_for(cfg) {
                Err(_) => None,
                Ok(forge) => match forge.find_open(&repo, r#ref) {
                    Ok(Some(pr)) => pr.number,
                    _ => None,
                },
            },
        },
    };
    let Some(pr_number) = pr_number else {
        return hold_land_verdict(
            cfg,
            &request_id,
            r#ref.as_deref(),
            commit.as_deref(),
            verdict,
            excerpt.as_deref(),
        );
    };

    let queue = train_queue(cfg)?;
    let Some(head) = queue.first().cloned() else {
        // The queue is empty: record the verdict, announce idle.
        record_land_verdict(
            cfg,
            pr_number,
            &request_id,
            r#ref.as_deref(),
            commit.as_deref(),
            verdict,
            excerpt.as_deref(),
        )?;
        return Ok(("merge.train.idle", json!({})));
    };
    if head.number != pr_number {
        // The pull request is not the head (not yet queued by
        // `pm.approved`, or queued behind the head): record the verdict,
        // announce the head.
        record_land_verdict(
            cfg,
            pr_number,
            &request_id,
            r#ref.as_deref(),
            commit.as_deref(),
            verdict,
            excerpt.as_deref(),
        )?;
        return Ok((
            "merge.train.queued",
            json!({ "ticket": &head.ticket, "number": head.number, "position": 1 }),
        ));
    }
    // The open pull request is the head. A `commit` that exactly equals
    // the head's recorded SHA (both present and equal) acts on the head;
    // otherwise the verdict is recorded and the head is neither merged
    // nor dropped.
    if commit
        .as_deref()
        .is_some_and(|c| head.commit.as_deref() == Some(c))
    {
        // A later verdict for the same pull request replaces any recorded
        // one; the head is acted on, so the record is removed.
        let _ = fs::remove_file(land_verdict_path(cfg, head.number));
        if job.kind == "land.passed" {
            let repo = RepoRef::from_config(cfg).ok_or("no [repo] is configured")?;
            let forge = forge_for(cfg).map_err(|e| e.to_string())?;
            return merge_head(cfg, &*forge, &repo, head, queue);
        }
        let reason = match &excerpt {
            Some(e) => format!("land.failed: {e}"),
            None => "land.failed".to_owned(),
        };
        return drop_and_advance(cfg, head, reason, false);
    }
    // A different SHA, or the head has no recorded SHA yet: record the
    // verdict, announce the head.
    record_land_verdict(
        cfg,
        pr_number,
        &request_id,
        r#ref.as_deref(),
        commit.as_deref(),
        verdict,
        excerpt.as_deref(),
    )?;
    Ok((
        "merge.train.queued",
        json!({ "ticket": &head.ticket, "number": head.number, "position": 1 }),
    ))
}

/// Merge the `head` through the forge with `[merge] method`, remove it
/// from the queue, close its linked issue, run the `[deploy]` hook, sync
/// the checkout, wake the backlog feeder, and advance. A refused or failed
/// merge drops the head.
fn merge_head(
    cfg: &Config,
    forge: &dyn Forge,
    repo: &RepoRef,
    head: QueueEntry,
    queue: Vec<QueueEntry>,
) -> Result<(&'static str, serde_json::Value), String> {
    match forge.merge_pr(repo, head.number, cfg.merge.method()) {
        Ok(()) => {
            let mut q = queue;
            q.remove(0);
            save_train_queue(cfg, &q)?;
            // The head is merged and out of the queue: close its linked
            // issue, when the ticket names one, before the `[deploy]` hook
            // runs. A failed close is recorded and never undoes the merge
            // or stops the train.
            close_head_issue(cfg, forge, repo, &head)?;
            // The head is merged and out of the queue: run the `[deploy]`
            // hook, if one is configured, before the train advances. A
            // failed or timed-out hook never undoes the merge or stops the
            // train.
            run_deploy_hook(cfg, &head)?;
            // The head is merged and out of the queue: sync the `[repo]`
            // checkout to the merged base, before the train advances. A
            // failed sync never undoes the merge, never stops the train
            // and never changes the announced result.
            sync_checkout(cfg, &head)?;
            // The head is merged and out of the queue: wake the backlog
            // feeder, when it is on and a `backlog.check` route is
            // configured, so the feed moves without another approval. A
            // dropped head never reaches here, and the announced result is
            // unchanged.
            wake_backlog_feeder(cfg)?;
            advance(
                cfg,
                HeadOutcome::Merged {
                    ticket: head.ticket.clone(),
                    number: head.number,
                    commit: head.commit.clone(),
                },
            )
        }
        // A refusal (401/403) or any other failed merge drops the head; no
        // other credential is tried, and the forge scrubs the token from
        // its message.
        Err(ForgeError::Refused(reason)) => drop_and_advance(cfg, head, reason, true),
        Err(e) => drop_and_advance(cfg, head, e.to_string(), false),
    }
}

/// After `prepare_head` records the head's new SHA, look for the head's
/// recorded land verdict (`state/merge-train/land/<number>.json`): a
/// recorded `verdict` `"pass"` whose recorded `commit` exactly equals the
/// newly recorded SHA merges the head as a matching `ci.passed` would and
/// continues with the resulting announcement, a recorded `verdict`
/// `"fail"` with a matching commit drops it as a matching `ci.failed`
/// would and continues, and a recorded `commit` that differs leaves the
/// earlier verdict recorded and the head neither merged nor dropped,
/// announcing `ci.requested` with the new SHA. An applied (merged or
/// dropped) recorded verdict is removed from `state/merge-train/land/`.
fn apply_recorded_land_verdict(
    cfg: &Config,
    head: &QueueEntry,
    new_sha: &str,
    queue: Vec<QueueEntry>,
) -> Result<(&'static str, serde_json::Value), String> {
    let ci_requested = || -> Result<(&'static str, serde_json::Value), String> {
        Ok((
            "ci.requested",
            json!({ "ticket": &head.ticket, "number": head.number, "commit": new_sha }),
        ))
    };
    let path = land_verdict_path(cfg, head.number);
    let Ok(text) = fs::read_to_string(&path) else {
        // No recorded verdict: announce `ci.requested` with the new SHA.
        return ci_requested();
    };
    let Ok(record) = serde_json::from_str::<serde_json::Value>(&text) else {
        return ci_requested();
    };
    let verdict = record.get("verdict").and_then(|v| v.as_str());
    let commit = record.get("commit").and_then(|v| v.as_str());
    if commit == Some(new_sha) {
        // A matching verdict: apply it and remove the record.
        let _ = fs::remove_file(&path);
        if verdict == Some("pass") {
            let repo = RepoRef::from_config(cfg).ok_or("no [repo] is configured")?;
            let forge = forge_for(cfg).map_err(|e| e.to_string())?;
            return merge_head(cfg, &*forge, &repo, head.clone(), queue);
        }
        if verdict == Some("fail") {
            let excerpt = record.get("excerpt").and_then(|v| v.as_str());
            let reason = match excerpt {
                Some(e) => format!("land.failed: {e}"),
                None => "land.failed".to_owned(),
            };
            return drop_and_advance(cfg, head.clone(), reason, false);
        }
    }
    // A differing commit (or an unknown verdict): leave the verdict
    // recorded and announce `ci.requested` with the new SHA.
    ci_requested()
}

/// What a finished head did, for the announcement when the queue runs dry.
enum HeadOutcome {
    Merged {
        ticket: String,
        number: u64,
        commit: Option<String>,
    },
    Dropped {
        ticket: String,
        number: u64,
        reason: String,
        refused: bool,
    },
}

/// A reason for a `ci.failed` drop, naming the failing checks when the
/// event carries them.
fn ci_failure_reason(job: &Event) -> String {
    let Some(f) = job.payload.get("failing").and_then(|v| v.as_array()) else {
        return "ci failed".to_owned();
    };
    let names: Vec<&str> = f
        .iter()
        .filter_map(|c| c.get("name").and_then(|v| v.as_str()))
        .collect();
    if names.is_empty() {
        "ci failed".to_owned()
    } else {
        format!("ci failed: {}", names.join(", "))
    }
}

/// A reason for a `ci.timed_out` drop, naming the timed-out checks when
/// the event carries them.
fn ci_timed_out_reason(job: &Event) -> String {
    let Some(t) = job.payload.get("timed_out").and_then(|v| v.as_array()) else {
        return "ci timed out".to_owned();
    };
    let names: Vec<&str> = t
        .iter()
        .filter_map(|c| c.get("name").and_then(|v| v.as_str()))
        .collect();
    if names.is_empty() {
        "ci timed out".to_owned()
    } else {
        format!("ci timed out: {}", names.join(", "))
    }
}

/// Drop the head from the queue, record it in `state/merge-train/failed.json`,
/// and advance the train.
fn drop_and_advance(
    cfg: &Config,
    head: QueueEntry,
    reason: String,
    refused: bool,
) -> Result<(&'static str, serde_json::Value), String> {
    let mut queue = train_queue(cfg)?;
    queue.retain(|e| e.number != head.number);
    save_train_queue(cfg, &queue)?;
    record_failed(cfg, &head, &reason, refused)?;
    advance(
        cfg,
        HeadOutcome::Dropped {
            ticket: head.ticket,
            number: head.number,
            reason,
            refused,
        },
    )
}

/// Prepare the next head after one finished, in the same run, so the queue
/// keeps moving without another approval. When the queue runs dry, announce
/// the outcome of the head that just finished.
fn advance(
    cfg: &Config,
    outcome: HeadOutcome,
) -> Result<(&'static str, serde_json::Value), String> {
    let mut outcome = outcome;
    loop {
        let queue = train_queue(cfg)?;
        let Some(next) = queue.first().cloned() else {
            return match outcome {
                HeadOutcome::Merged {
                    ticket,
                    number,
                    commit,
                } => Ok((
                    "pr.merged",
                    json!({ "ticket": &ticket, "number": number, "commit": commit.as_ref() }),
                )),
                HeadOutcome::Dropped {
                    ticket,
                    number,
                    reason,
                    refused,
                } => {
                    let mut payload =
                        json!({ "ticket": &ticket, "number": number, "reason": reason });
                    if refused {
                        payload["refused"] = json!(true);
                    }
                    Ok(("merge.train.failed", payload))
                }
            };
        };
        match prepare_head(cfg, &next) {
            Ok(sha) => {
                let mut q = queue;
                q[0].commit = Some(sha.clone());
                save_train_queue(cfg, &q)?;
                // The next head's new SHA is recorded: apply a recorded
                // land verdict for it, when one matches the new SHA.
                let next = q[0].clone();
                return apply_recorded_land_verdict(cfg, &next, &sha, q);
            }
            Err((reason, refused)) => {
                // This head cannot be prepared either: drop it and keep
                // advancing.
                let mut q = queue;
                q.remove(0);
                save_train_queue(cfg, &q)?;
                record_failed(cfg, &next, &reason, refused)?;
                outcome = HeadOutcome::Dropped {
                    ticket: next.ticket,
                    number: next.number,
                    reason,
                    refused,
                };
            }
        }
    }
}

/// Prepare the head in the ticket's worktree (`<worktrees root>/<ticket>`,
/// branch `fabricate/<ticket>`): `git fetch <remote> <base>`, then
/// `git rebase <remote>/<base>` (or `git merge <remote>/<base>` when
/// `[merge] method` is `merge`), then `git push --force-with-lease`, and
/// return the new head SHA (`git rev-parse HEAD`). On a conflict the update
/// is aborted and the worktree left clean, and the reason is returned.
fn prepare_head(cfg: &Config, head: &QueueEntry) -> Result<String, (String, bool)> {
    let wt = cfg.worktrees_root().join(&head.ticket);
    let branch = format!("fabricate/{}", head.ticket);
    let remote = cfg.merge.remote();
    let base = cfg.merge.base();
    let upstream = format!("{remote}/{base}");

    let (ok, out) = git_in(cfg, &wt, &["fetch", remote, base]);
    if !ok {
        return Err((format!("fetch {remote} {base} failed: {out}"), false));
    }
    let (ok, out) = match cfg.merge.method() {
        MergeMethod::Rebase => git_in(cfg, &wt, &["rebase", &upstream]),
        MergeMethod::Merge => git_in(cfg, &wt, &["merge", &upstream]),
    };
    if !ok {
        // A conflict (or another failure): abort the update and leave the
        // worktree clean.
        let _ = match cfg.merge.method() {
            MergeMethod::Rebase => git_in(cfg, &wt, &["rebase", "--abort"]),
            MergeMethod::Merge => git_in(cfg, &wt, &["merge", "--abort"]),
        };
        return Err((format!("update onto {upstream} failed: {out}"), false));
    }
    let (ok, out) = git_in(cfg, &wt, &["push", "--force-with-lease", remote, &branch]);
    if !ok {
        return Err((format!("push {branch} failed: {out}"), false));
    }
    let (ok, sha) = git_in(cfg, &wt, &["rev-parse", "HEAD"]);
    if !ok {
        return Err((format!("rev-parse HEAD failed: {sha}"), false));
    }
    Ok(sha.trim().to_owned())
}

/// Run git in `dir` with the configured git; returns (ok, combined output).
pub(crate) fn git_in(cfg: &Config, dir: &Path, args: &[&str]) -> (bool, String) {
    let mut c = Command::new(cfg.tools.git());
    c.arg("-C").arg(dir);
    if let Some(n) = &cfg.merge.author_name {
        c.arg("-c").arg(format!("user.name={n}"));
    }
    if let Some(e) = &cfg.merge.author_email {
        c.arg("-c").arg(format!("user.email={e}"));
    }
    // Never block on a prompt: a push that needs a login should fail.
    c.env("GIT_TERMINAL_PROMPT", "0");
    match c.args(args).output() {
        Ok(o) => {
            let mut s = String::from_utf8_lossy(&o.stdout).into_owned();
            s.push_str(&String::from_utf8_lossy(&o.stderr));
            (o.status.success(), s)
        }
        Err(e) => (false, format!("cannot run git: {e}")),
    }
}

/// A dropped head, kept in `state/merge-train/failed.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct FailedEntry {
    ticket: String,
    number: u64,
    reason: String,
    refused: bool,
}

/// The dropped heads: `<state_root>/state/merge-train/failed.json`.
fn train_failed_path(cfg: &Config) -> PathBuf {
    cfg.factory
        .state_root
        .join("state")
        .join("merge-train")
        .join("failed.json")
}

/// Record a dropped head in `failed.json`, keeping the earlier entries.
fn record_failed(
    cfg: &Config,
    head: &QueueEntry,
    reason: &str,
    refused: bool,
) -> Result<(), String> {
    let path = train_failed_path(cfg);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut failed: Vec<FailedEntry> = match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            return Err(format!(
                "cannot read the merge-train failures {}: {e}",
                path.display()
            ))
        }
    };
    failed.push(FailedEntry {
        ticket: head.ticket.clone(),
        number: head.number,
        reason: reason.to_owned(),
        refused,
    });
    write_json_atomic(&path, &failed).map_err(|e| e.to_string())
}

/// The issue number a `GH-<n>` ticket names, when `<n>` is a positive
/// integer.
fn gh_issue_number(ticket: &str) -> Option<u64> {
    let n = ticket.strip_prefix("GH-")?.parse::<u64>().ok()?;
    (n > 0).then_some(n)
}

/// Close the merged `head`'s linked issue, when its ticket names one: a
/// ticket `GH-<n>` with `<n>` a positive integer closes issue `n` through
/// `forge.close_issue`; any other ticket makes no forge call. A successful
/// close writes nothing. A failed close (refused, failed, or unsupported)
/// is recorded in `state/merge-train/close-failed/<number>.json` with the
/// scrubbed `reason`, and never undoes the merge or stops the train.
fn close_head_issue(
    cfg: &Config,
    forge: &dyn Forge,
    repo: &RepoRef,
    head: &QueueEntry,
) -> Result<(), String> {
    let Some(issue) = gh_issue_number(&head.ticket) else {
        return Ok(());
    };
    if let Err(e) = forge.close_issue(repo, issue) {
        let reason = match &e {
            ForgeError::Refused(m) | ForgeError::Failed(m) | ForgeError::Unsupported(m) => m,
        };
        record_close_failed(cfg, head, issue, reason)?;
    }
    Ok(())
}

/// A failed issue close, kept in
/// `state/merge-train/close-failed/<number>.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CloseFailedRecord {
    /// The merged head's ticket.
    ticket: String,
    /// The head's pull request number (the record's file name).
    number: u64,
    /// The issue the close tried to close.
    issue: u64,
    /// The forge's message, scrubbed of every `[secrets.*]` value.
    reason: String,
}

/// A failed issue close:
/// `<state_root>/state/merge-train/close-failed/<number>.json`.
fn close_failed_path(cfg: &Config, number: u64) -> PathBuf {
    cfg.factory
        .state_root
        .join("state")
        .join("merge-train")
        .join("close-failed")
        .join(format!("{number}.json"))
}

/// Record a failed issue close for the merged `head`, atomically, in
/// `state/merge-train/close-failed/<number>.json`, with the `reason`
/// scrubbed of every `[secrets.*]` value. The record never undoes the merge
/// or stops the train.
fn record_close_failed(
    cfg: &Config,
    head: &QueueEntry,
    issue: u64,
    reason: &str,
) -> Result<(), String> {
    let record = CloseFailedRecord {
        ticket: head.ticket.clone(),
        number: head.number,
        issue,
        reason: scrub_secrets(cfg, reason),
    };
    let path = close_failed_path(cfg, head.number);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    write_json_atomic(&path, &record).map_err(|e| e.to_string())
}

/// The result of one `[[deploy.targets]]` entry in a deploy run.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct TargetResult {
    /// The target's `name`.
    name: String,
    /// Whether the target's deploy (and verify, when configured) exited 0.
    ok: bool,
    /// Why the target failed; empty when it passed.
    reason: String,
    /// The rollback hook's exit code, when the rollback ran; `null` when
    /// it did not run (the target passed, or it could not start or timed
    /// out).
    rollback_exit: Option<u32>,
}

/// A deploy hook run, kept in `state/merge-train/deploy/<number>.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct DeployRecord {
    ticket: String,
    number: u64,
    /// The head commit, when the approval named one.
    commit: Option<String>,
    /// Whether the hook exited 0 (for a `[[deploy.targets]]` run, whether
    /// no target failed).
    ok: bool,
    /// The hook's exit code; `null` when the command could not start or
    /// timed out (for a `[[deploy.targets]]` run, the failing step's exit
    /// code, `null` when there was none or it could not start or timed
    /// out).
    exit_code: Option<u32>,
    /// Whether the hook was killed for running past `[deploy] timeout_secs`
    /// (for a `[[deploy.targets]]` run, whether the failing step was).
    timed_out: bool,
    /// The hook's stdout and stderr, scrubbed of every secret, at most the
    /// last 3 KB (for a `[[deploy.targets]]` run, the failing step's).
    output: String,
    /// The per-target results of a `[[deploy.targets]]` run, in listed
    /// order; empty for a legacy `[deploy] command` hook run.
    targets: Vec<TargetResult>,
    /// The name of the next target that promotion is waiting to run (the
    /// target that passed has `auto_promote` false), when the run stopped
    /// there; `null` otherwise.
    promotion_waiting: Option<String>,
}

/// A deploy hook run: `<state_root>/state/merge-train/deploy/<number>.json`.
fn deploy_record_path(cfg: &Config, number: u64) -> PathBuf {
    cfg.factory
        .state_root
        .join("state")
        .join("merge-train")
        .join("deploy")
        .join(format!("{number}.json"))
}

/// The `[deploy]` hook's outcome for one run.
enum DeployOutcome {
    /// The hook ran and exited 0.
    Done { exit_code: u32, output: String },
    /// The hook ran and exited non-zero.
    Failed { exit_code: u32, output: String },
    /// The hook was killed for running past `[deploy] timeout_secs`.
    TimedOut { output: String },
    /// The hook could not start.
    CannotStart { reason: String },
}

/// Run the post-merge deploy for the merged `head`: when
/// `[[deploy.targets]]` is non-empty, the targets run in listed order
/// instead of the legacy hook ([`run_deploy_targets`]); otherwise, when
/// `[deploy] command` is configured, an empty `command` runs nothing,
/// records nothing and announces nothing, and `command[0]` runs with
/// `command[1..]` as its arguments — as argv, never through a shell, so an
/// argument containing shell syntax is passed through literally — in the
/// `[repo]` checkout, and is killed after `[deploy] timeout_secs`. The
/// combined stdout and stderr, at most the last 3 KB, is scrubbed of every
/// `[secrets.*]` value (the `[merge] token` names one of them, so it is
/// included) and recorded in `state/merge-train/deploy/<number>.json`;
/// `deploy.done` (exit 0) or `deploy.failed` (a non-zero exit, a timeout,
/// or a command that could not start, with `reason` `exit <code>`,
/// `timed_out` or `cannot start: ...` and the scrubbed `output`) is written
/// to the inbox directly with `ticket`, `number` and `commit`. A failed or
/// timed-out hook never undoes the merge or stops the train.
fn run_deploy_hook(cfg: &Config, head: &QueueEntry) -> Result<(), String> {
    // `[[deploy.targets]]` runs the named destinations in listed order
    // instead of the legacy `[deploy] command` hook.
    if !cfg.deploy.targets.is_empty() {
        return run_deploy_targets(cfg, head);
    }
    if cfg.deploy.command.is_empty() {
        return Ok(());
    }
    let outcome = match cfg.repo.as_ref().and_then(|r| r.checkout.as_deref()) {
        None => DeployOutcome::CannotStart {
            reason: "no `repo.checkout` is configured to run the deploy hook in".to_owned(),
        },
        Some(checkout) => run_deploy_process(cfg, checkout),
    };
    let (ok, exit_code, timed_out, kind, reason) = match &outcome {
        DeployOutcome::Done { exit_code, .. } => {
            (true, Some(*exit_code), false, "deploy.done", None)
        }
        DeployOutcome::Failed { exit_code, .. } => (
            false,
            Some(*exit_code),
            false,
            "deploy.failed",
            Some(format!("exit {exit_code}")),
        ),
        DeployOutcome::TimedOut { .. } => (
            false,
            None,
            true,
            "deploy.failed",
            Some("timed_out".to_owned()),
        ),
        DeployOutcome::CannotStart { reason } => (
            false,
            None,
            false,
            "deploy.failed",
            Some(format!("cannot start: {reason}")),
        ),
    };
    let raw = match &outcome {
        DeployOutcome::Done { output, .. }
        | DeployOutcome::Failed { output, .. }
        | DeployOutcome::TimedOut { output, .. } => output.as_str(),
        DeployOutcome::CannotStart { .. } => "",
    };
    let scrubbed = scrub_secrets(cfg, raw);
    let output = tail_3kb(&scrubbed).to_owned();
    let record = DeployRecord {
        ticket: head.ticket.clone(),
        number: head.number,
        commit: head.commit.clone(),
        ok,
        exit_code,
        timed_out,
        output: output.clone(),
        targets: Vec::new(),
        promotion_waiting: None,
    };
    let path = deploy_record_path(cfg, head.number);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    write_json_atomic(&path, &record).map_err(|e| e.to_string())?;
    let mut payload = json!({
        "ticket": &head.ticket,
        "number": head.number,
        "commit": head.commit.as_ref(),
    });
    if let Some(reason) = &reason {
        payload["reason"] = json!(reason);
    }
    if kind == "deploy.failed" {
        payload["output"] = json!(output);
    }
    let inbox = Inbox::open(&cfg.factory.state_root).map_err(|e| e.to_string())?;
    let ev = Event::new(kind, "worker", payload).map_err(|e| e.to_string())?;
    inbox.emit(&ev).map_err(|e| e.to_string())?;
    Ok(())
}

/// Run the `[[deploy.targets]]` for the merged `head`, in listed order,
/// instead of the legacy `[deploy] command` hook. For each target, the
/// deploy argv — the target's `command` for `local`; the target's
/// `command` when set, otherwise `eas build --non-interactive` or
/// `eas update --non-interactive`, for `eas-build` / `eas-update` — runs
/// as argv, never through a shell, in the `[repo]` checkout, bounded by
/// `[deploy] timeout_secs`; when it exits 0 and the target's `verify` argv
/// is non-empty, `verify` runs as one argv in the checkout with
/// `FABRICATE_DEPLOY_URL` set to the target's `url` when the target has
/// one. A deploy that fails, times out or cannot start, or a verify that
/// fails, records the target as failed, writes `deploy.failed` to the
/// inbox directly with `ticket`, `number`, `commit`, `target`, `reason`
/// and the scrubbed `output`, runs the target's `rollback` argv when
/// non-empty (the rollback hook) and records whether it exited 0, and
/// stops: no later target runs. A target whose deploy and verify pass
/// records the target as passed, writes `deploy.done` to the inbox
/// directly with `ticket`, `number`, `commit` and `target`, and continues
/// to the next target only when the target's `auto_promote` is true; when
/// it is false and a later target exists, the run stops there and the
/// record's `promotion_waiting` holds the next target's name — the target
/// promotion is waiting to run, behind the PM/human gate. The per-target
/// results are recorded in `state/merge-train/deploy/<number>.json`
/// alongside the existing fields. A failed deploy or verify never undoes
/// the merge and never stops the queue.
fn run_deploy_targets(cfg: &Config, head: &QueueEntry) -> Result<(), String> {
    let timeout = cfg.deploy.timeout_secs();
    let mut results: Vec<TargetResult> = Vec::new();
    // The `deploy.*` events to write to the inbox directly, in run order:
    // the kind, the target's `name`, and, for `deploy.failed`, the reason
    // and the scrubbed output.
    let mut events: Vec<(String, String, Option<String>, Option<String>)> = Vec::new();
    let mut ok = true;
    let mut exit_code: Option<u32> = None;
    let mut timed_out = false;
    let mut output = String::new();
    let mut promotion_waiting: Option<String> = None;

    for (i, target) in cfg.deploy.targets.iter().enumerate() {
        // The deploy argv for the target's adapter.
        let command = match target.adapter {
            DeployTargetAdapter::Local => target.command.clone(),
            DeployTargetAdapter::EasBuild => {
                if target.command.is_empty() {
                    vec![
                        "eas".to_owned(),
                        "build".to_owned(),
                        "--non-interactive".to_owned(),
                    ]
                } else {
                    target.command.clone()
                }
            }
            DeployTargetAdapter::EasUpdate => {
                if target.command.is_empty() {
                    vec![
                        "eas".to_owned(),
                        "update".to_owned(),
                        "--non-interactive".to_owned(),
                    ]
                } else {
                    target.command.clone()
                }
            }
        };
        // The failing step, when there is one: the deploy, or the verify
        // (run only when the deploy exited 0 and `verify` is non-empty),
        // as (reason, exit code, timed out) with the step's raw output.
        let (failed, raw): (Option<(String, Option<u32>, bool)>, String) = if command.is_empty() {
            (
                Some((
                    format!(
                        "cannot start: no `command` is configured for the target `{}`",
                        target.name
                    ),
                    None,
                    false,
                )),
                String::new(),
            )
        } else {
            let deploy = match cfg.repo.as_ref().and_then(|r| r.checkout.as_deref()) {
                None => WatchedOutcome::CannotStart {
                    reason: "no `repo.checkout` is configured to run the deploy in".to_owned(),
                },
                Some(checkout) => run_watched(&command, checkout, timeout),
            };
            match &deploy {
                WatchedOutcome::Done { .. } if target.verify.is_empty() => (None, String::new()),
                WatchedOutcome::Done { .. } => {
                    let env = match &target.url {
                        Some(url) => {
                            vec![("FABRICATE_DEPLOY_URL".to_owned(), url.clone())]
                        }
                        None => Vec::new(),
                    };
                    let verify = match cfg.repo.as_ref().and_then(|r| r.checkout.as_deref()) {
                        None => WatchedOutcome::CannotStart {
                            reason: "no `repo.checkout` is configured to run the verify in"
                                .to_owned(),
                        },
                        Some(checkout) => run_watched_env(&target.verify, checkout, timeout, &env),
                    };
                    match &verify {
                        WatchedOutcome::Done { .. } => (None, String::new()),
                        WatchedOutcome::Failed {
                            exit_code: code,
                            output,
                        } => (
                            Some((format!("verify: exit {code}"), Some(*code), false)),
                            output.clone(),
                        ),
                        WatchedOutcome::TimedOut { output } => (
                            Some(("verify: timed_out".to_owned(), None, true)),
                            output.clone(),
                        ),
                        WatchedOutcome::CannotStart { reason } => (
                            Some((format!("verify: cannot start: {reason}"), None, false)),
                            String::new(),
                        ),
                    }
                }
                WatchedOutcome::Failed {
                    exit_code: code,
                    output,
                } => (
                    Some((format!("exit {code}"), Some(*code), false)),
                    output.clone(),
                ),
                WatchedOutcome::TimedOut { output } => {
                    (Some(("timed_out".to_owned(), None, true)), output.clone())
                }
                WatchedOutcome::CannotStart { reason } => (
                    Some((format!("cannot start: {reason}"), None, false)),
                    String::new(),
                ),
            }
        };
        if let Some((reason, code, to)) = failed {
            // A deploy that failed, timed out or could not start, or a
            // verify that failed: record the target as failed, run the
            // rollback hook, and stop — no later target runs.
            let scrubbed = tail_3kb(&scrub_secrets(cfg, &raw)).to_owned();
            let rollback_exit = run_target_rollback(cfg, target, timeout);
            results.push(TargetResult {
                name: target.name.clone(),
                ok: false,
                reason: reason.clone(),
                rollback_exit,
            });
            events.push((
                "deploy.failed".to_owned(),
                target.name.clone(),
                Some(reason),
                Some(scrubbed.clone()),
            ));
            ok = false;
            exit_code = code;
            timed_out = to;
            output = scrubbed;
            break;
        }
        // The deploy (and verify, when configured) passed.
        results.push(TargetResult {
            name: target.name.clone(),
            ok: true,
            reason: String::new(),
            rollback_exit: None,
        });
        events.push(("deploy.done".to_owned(), target.name.clone(), None, None));
        // Continue to the next target only when `auto_promote` is true;
        // otherwise the promotion waits for the PM/human gate, and the
        // record names the target the promotion is waiting to run.
        if !target.auto_promote && i + 1 < cfg.deploy.targets.len() {
            promotion_waiting = Some(cfg.deploy.targets[i + 1].name.clone());
            break;
        }
    }

    let record = DeployRecord {
        ticket: head.ticket.clone(),
        number: head.number,
        commit: head.commit.clone(),
        ok,
        exit_code,
        timed_out,
        output,
        targets: results,
        promotion_waiting,
    };
    let path = deploy_record_path(cfg, head.number);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    write_json_atomic(&path, &record).map_err(|e| e.to_string())?;
    let inbox = Inbox::open(&cfg.factory.state_root).map_err(|e| e.to_string())?;
    for (kind, target_name, reason, output) in events {
        let mut payload = json!({
            "ticket": &head.ticket,
            "number": head.number,
            "commit": head.commit.as_ref(),
            "target": &target_name,
        });
        if let Some(reason) = &reason {
            payload["reason"] = json!(reason);
        }
        if let Some(output) = &output {
            payload["output"] = json!(output);
        }
        let ev = Event::new(&kind, "worker", payload).map_err(|e| e.to_string())?;
        inbox.emit(&ev).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Run the target's `rollback` argv (the rollback hook) when non-empty —
/// as argv, never through a shell, in the `[repo]` checkout, bounded by
/// `[deploy] timeout_secs` — and return its exit code; `null` when the
/// rollback did not run (not configured, no checkout) or could not start
/// or timed out.
fn run_target_rollback(cfg: &Config, target: &DeployTarget, timeout: u64) -> Option<u32> {
    if target.rollback.is_empty() {
        return None;
    }
    let checkout = cfg.repo.as_ref().and_then(|r| r.checkout.as_deref())?;
    match run_watched(&target.rollback, checkout, timeout) {
        WatchedOutcome::Done { exit_code, .. } | WatchedOutcome::Failed { exit_code, .. } => {
            Some(exit_code)
        }
        WatchedOutcome::TimedOut { .. } | WatchedOutcome::CannotStart { .. } => None,
    }
}

/// Sync the `[repo]` checkout to the merged base after a head is merged and
/// out of the queue: `git fetch <remote> <base>`, then
/// `git merge --ff-only <remote>/<base>` in the checkout, with `<remote>`
/// the `[merge] remote` (default `origin`) and `<base>` the `[merge] base`
/// (default `main`). Fast-forward only: never a `reset`, a `rebase`, a
/// non-ff merge or anything that discards local work. On success
/// `checkout.synced` is written to the inbox directly (unrouted, like
/// `deploy.done`) with `ticket`, `number`, `commit` (the checkout's new
/// HEAD SHA) and `updated` (`true` when the HEAD moved, `false` when the
/// checkout was already at `<remote>/<base>`). When the checkout cannot be
/// fast-forwarded — no `repo.checkout` is configured, the fetch fails, the
/// checkout is not on branch `<base>`, or the merge cannot fast-forward
/// (local commits, divergence, local changes) — the checkout is left
/// exactly as it was and `checkout.sync.failed` is written to the inbox
/// directly with `ticket`, `number` and `reason` (short, including git's
/// message, scrubbed of every `[secrets.*]` value). A failed sync never
/// undoes the merge, never stops the train and never changes the stage's
/// announced result.
fn sync_checkout(cfg: &Config, head: &QueueEntry) -> Result<(), String> {
    let remote = cfg.merge.remote();
    let base = cfg.merge.base();
    let upstream = format!("{remote}/{base}");
    let outcome = match cfg.repo.as_ref().and_then(|r| r.checkout.as_deref()) {
        None => Err("no `repo.checkout` is configured".to_owned()),
        Some(checkout) => sync_checkout_git(cfg, checkout, &upstream, remote, base),
    };
    let (kind, payload) = match outcome {
        Ok((commit, updated)) => (
            "checkout.synced",
            json!({
                "ticket": &head.ticket,
                "number": head.number,
                "commit": commit,
                "updated": updated,
            }),
        ),
        Err(reason) => (
            "checkout.sync.failed",
            json!({
                "ticket": &head.ticket,
                "number": head.number,
                "reason": scrub_secrets(cfg, &reason),
            }),
        ),
    };
    let inbox = Inbox::open(&cfg.factory.state_root).map_err(|e| e.to_string())?;
    let ev = Event::new(kind, "worker", payload).map_err(|e| e.to_string())?;
    inbox.emit(&ev).map_err(|e| e.to_string())?;
    Ok(())
}

/// After a head is merged, wake the backlog feeder: when `[backlog]
/// enabled` and a `backlog.check` route is configured, emit `backlog.check`
/// to the inbox directly (an empty payload, unrouted in this slice: the
/// operator's route sends it to the `backlog` lane). Otherwise emit
/// nothing. A dropped head never calls this, and the train's announced
/// result is unchanged. No timers, no polling (RULES.md §1, §5).
fn wake_backlog_feeder(cfg: &Config) -> Result<(), String> {
    if !cfg.backlog.enabled() {
        return Ok(());
    }
    if Router::new(&cfg.routes).lane_for("backlog.check").is_none() {
        return Ok(());
    }
    let inbox = Inbox::open(&cfg.factory.state_root).map_err(|e| e.to_string())?;
    let ev = Event::new("backlog.check", "worker", json!({})).map_err(|e| e.to_string())?;
    inbox.emit(&ev).map_err(|e| e.to_string())?;
    Ok(())
}

/// The git half of the checkout sync, in `checkout`: `git fetch <remote>
/// <base>`, then, when the checkout is on branch `<base>`,
/// `git merge --ff-only <remote>/<base>`. Returns the checkout's new HEAD
/// SHA and whether it moved; the error is a short reason including git's
/// message, the checkout left exactly as it was (a failed fast-forward
/// touches nothing).
fn sync_checkout_git(
    cfg: &Config,
    checkout: &Path,
    upstream: &str,
    remote: &str,
    base: &str,
) -> Result<(String, bool), String> {
    let (ok, out) = git_in(cfg, checkout, &["fetch", remote, base]);
    if !ok {
        return Err(format!("fetch {remote} {base} failed: {}", out.trim()));
    }
    let (ok, branch) = git_in(cfg, checkout, &["rev-parse", "--abbrev-ref", "HEAD"]);
    if !ok {
        return Err(format!(
            "cannot read the checkout branch: {}",
            branch.trim()
        ));
    }
    let branch = branch.trim().to_owned();
    if branch != base {
        return Err(format!("the checkout is on branch {branch}, not {base}"));
    }
    let (ok, old_head) = git_in(cfg, checkout, &["rev-parse", "HEAD"]);
    if !ok {
        return Err(format!(
            "cannot read the checkout HEAD: {}",
            old_head.trim()
        ));
    }
    let old_head = old_head.trim().to_owned();
    let (ok, out) = git_in(cfg, checkout, &["merge", "--ff-only", upstream]);
    if !ok {
        // A failed fast-forward touches nothing: the checkout is left
        // exactly as it was.
        return Err(format!("merge --ff-only {upstream} failed: {}", out.trim()));
    }
    let (ok, new_head) = git_in(cfg, checkout, &["rev-parse", "HEAD"]);
    if !ok {
        return Err(format!(
            "cannot read the checkout HEAD: {}",
            new_head.trim()
        ));
    }
    let new_head = new_head.trim().to_owned();
    let updated = new_head != old_head;
    Ok((new_head, updated))
}

/// The outcome of a command run under the watchdog process.
pub(crate) enum WatchedOutcome {
    /// The command ran and exited 0.
    Done { exit_code: u32, output: String },
    /// The command ran and exited non-zero.
    Failed { exit_code: u32, output: String },
    /// The command was killed for running past `timeout_secs`.
    TimedOut { output: String },
    /// The command could not start.
    CannotStart { reason: String },
}

/// Spawn `command` (argv, never through a shell) in `dir` with stdin
/// closed and stdout+stderr captured, under a watchdog process that kills
/// it after `timeout_secs`, wait for it, and classify its outcome. The
/// timeout lives in the watchdog process, so the factory keeps no timer
/// (RULES.md §1). The deploy hook and the local CI runner share this.
pub(crate) fn run_watched(command: &[String], dir: &Path, timeout_secs: u64) -> WatchedOutcome {
    run_watched_env(command, dir, timeout_secs, &[])
}

/// Spawn `command` (argv, never through a shell) in `dir` with stdin
/// closed and stdout+stderr captured, under a watchdog process that kills
/// it after `timeout_secs`, wait for it, and classify its outcome, with
/// each `(key, value)` set in the child's environment. The timeout lives
/// in the watchdog process, so the factory keeps no timer (RULES.md §1).
/// The local CI runner's browser job shares this.
pub(crate) fn run_watched_env(
    command: &[String],
    dir: &Path,
    timeout_secs: u64,
    env: &[(String, String)],
) -> WatchedOutcome {
    let mut spawn = Command::new(&command[0]);
    spawn
        .args(&command[1..])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in env {
        spawn.env(key, value);
    }
    let child = match spawn.spawn() {
        Ok(child) => child,
        Err(e) => {
            return WatchedOutcome::CannotStart {
                reason: e.to_string(),
            }
        }
    };
    // The watchdog: a separate process that kills the command after
    // `timeout_secs`. The timeout lives in that process, so the factory
    // keeps no timer (RULES.md §1).
    let watchdog = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "sleep {}; kill -s KILL {} 2>/dev/null",
            timeout_secs,
            child.id()
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok();
    let waited = child.wait_with_output();
    // The command is done; stop the watchdog so it leaves no sleep behind.
    if let Some(w) = &watchdog {
        let _ = Command::new("kill")
            .args(["-s", "KILL", &w.id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let out = match waited {
        Ok(out) => out,
        Err(e) => {
            return WatchedOutcome::CannotStart {
                reason: e.to_string(),
            }
        }
    };
    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    match out.status.code() {
        Some(code) if code == 0 => WatchedOutcome::Done {
            exit_code: code as u32,
            output,
        },
        Some(code) => WatchedOutcome::Failed {
            exit_code: code as u32,
            output,
        },
        // Killed by a signal: the watchdog's kill.
        None => WatchedOutcome::TimedOut { output },
    }
}

/// Spawn the hook in the checkout with its watchdog, wait for it, and
/// classify its outcome.
fn run_deploy_process(cfg: &Config, checkout: &Path) -> DeployOutcome {
    match run_watched(&cfg.deploy.command, checkout, cfg.deploy.timeout_secs()) {
        WatchedOutcome::Done { exit_code, output } => DeployOutcome::Done { exit_code, output },
        WatchedOutcome::Failed { exit_code, output } => DeployOutcome::Failed { exit_code, output },
        WatchedOutcome::TimedOut { output } => DeployOutcome::TimedOut { output },
        WatchedOutcome::CannotStart { reason } => DeployOutcome::CannotStart { reason },
    }
}

/// `output` with every `[secrets.*]` value (the `[merge] token` names one
/// of them, so it is included) replaced by `[redacted]`, longest value
/// first. A secret that cannot be resolved is left alone: its value is not
/// known, so it cannot be scrubbed.
pub(crate) fn scrub_secrets(cfg: &Config, output: &str) -> String {
    let mut values: Vec<String> = cfg
        .secrets
        .values()
        .filter_map(|r| r.resolve().ok())
        .map(|s| s.expose().to_owned())
        .collect();
    values.sort_by_key(|v| std::cmp::Reverse(v.len()));
    let mut out = output.to_owned();
    for v in &values {
        if !v.is_empty() {
            out = out.replace(v, "[redacted]");
        }
    }
    out
}

/// At most the last 3 KB of `s` (3000 bytes, backing to a char boundary).
pub(crate) fn tail_3kb(s: &str) -> &str {
    const LIMIT: usize = 3000;
    if s.len() <= LIMIT {
        return s;
    }
    let mut start = s.len() - LIMIT;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}
