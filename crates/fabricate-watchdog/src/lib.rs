//! The outside watchdog for stuck work (docs/watchdog.md, RULES §1).
//!
//! The factory core has no timers, so nothing in it can notice a worker
//! that died with an order in `active/`, or a build or reviewer that never
//! returns. This crate is the allowed exception: a separate command
//! (`fabricated watchdog`) that an **external** health check, a systemd
//! timer or cron line, runs now and then. It looks at the work orders in
//! `state/work/<lane>/active/` and flags two things:
//!
//! - **`worker-dead`**: the order's claim record names a process (pid and
//!   start time, so a pid the OS reused is not mistaken for the worker) and
//!   that process is gone.
//! - **`too-long`**: the order has been active longer than the threshold.
//!   A live worker that is merely slow is reported, nothing more.
//!
//! - **Unserved lanes**: orders sit in `pending/` longer than the grace
//!   period and no worker is running for the lane (workers register while
//!   they run). Report only: the watchdog never starts a worker.
//!
//! It writes `state/watchdog/report.json` and announces `watchdog.stuck`
//! (once for each new problem, not on every run). Report only by default.
//! With `requeue`, a dead worker's order goes back to `pending/` so a live
//! worker takes it again. It **never kills a process**, and never requeues
//! an order whose worker is alive or cannot be identified.
//!
//! It takes no writer lock: it adds an inbox file, moves an order file, and
//! writes its own report. Only one watchdog runs at a time.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use fabricate_core::atomic::write_json_atomic;
use fabricate_core::event::Event;
use fabricate_core::inbox::Inbox;
use fabricate_core::procinfo::{Liveness, ProcessId};
use fabricate_core::worker::WorkQueue;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const SCHEMA: &str = "fabricate.watchdog.v1";

#[derive(Debug, Clone)]
pub struct Options {
    /// Flag orders active longer than this many seconds. `None` or `0`: off.
    pub max_active_secs: Option<u64>,
    /// Flag a lane whose oldest pending order has waited longer than this
    /// many seconds with no worker running. `None` or `0`: off.
    pub pending_grace_secs: Option<u64>,
    /// Put a dead worker's order back in `pending/`.
    pub requeue: bool,
    /// The time to measure ages against. The caller reads the clock, so the
    /// check itself is deterministic.
    pub now: SystemTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Why {
    WorkerDead,
    TooLong,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerInfo {
    pub pid: u32,
    /// `alive`, `gone` or `unknown` (see [`Liveness`]).
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stuck {
    pub lane: String,
    pub event_id: String,
    /// The kind of the job's event (`plan.saved`, `code.done`, ...).
    pub kind: String,
    pub stage: String,
    pub ticket: Option<String>,
    /// The plan the job is about, when its event names one.
    pub plan: Option<String>,
    pub reasons: Vec<Why>,
    /// Seconds since the order was taken (or queued, with no claim record).
    pub age_secs: Option<u64>,
    /// `None` when no claim record says who took it.
    pub worker: Option<WorkerInfo>,
    pub requeued: bool,
}

/// A lane with orders waiting and no worker running for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unserved {
    pub lane: String,
    pub pending: usize,
    pub oldest_age_secs: u64,
    /// The kinds of the waiting jobs' events, sorted, without repeats.
    pub kinds: Vec<String>,
    /// Workers that registered for the lane and left a record.
    pub workers_on_record: usize,
    /// Of those, the ones still running (or that cannot be told from a
    /// reused pid).
    pub workers_running: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub schema: String,
    /// Unix seconds, from [`Options::now`].
    pub checked_at: u64,
    pub max_active_secs: Option<u64>,
    pub requeue_enabled: bool,
    /// Active orders looked at.
    pub active: usize,
    pub stuck: Vec<Stuck>,
    /// Lanes with orders waiting and nobody working.
    #[serde(default)]
    pub unserved: Vec<Unserved>,
    pub pending_grace_secs: Option<u64>,
    pub requeued: usize,
    /// Whether this run announced `watchdog.stuck`.
    pub announced: bool,
}

fn dir(state_root: &Path) -> PathBuf {
    state_root.join("state").join("watchdog")
}

/// `<state_root>/state/watchdog/report.json`
pub fn report_path(state_root: &Path) -> PathBuf {
    dir(state_root).join("report.json")
}

/// The last report, if the watchdog has run. Takes no lock.
pub fn read_report(state_root: &Path) -> std::io::Result<Option<Report>> {
    match fs::read_to_string(report_path(state_root)) {
        Ok(t) => serde_json::from_str(&t)
            .map(Some)
            .map_err(std::io::Error::other),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn key(s: &Stuck) -> String {
    format!("{}|{}|{:?}", s.lane, s.event_id, s.reasons)
}

fn secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn lanes(state_root: &Path) -> Result<Vec<String>, String> {
    let d = state_root.join("state").join("work");
    let rd = match fs::read_dir(&d) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", d.display())),
    };
    let mut v: Vec<String> = rd
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    Ok(v)
}

/// Look at every active work order, write the report, announce what is new,
/// and (with `requeue`) put dead workers' orders back.
pub fn check(state_root: &Path, opts: &Options) -> Result<Report, String> {
    let d = dir(state_root);
    fs::create_dir_all(&d).map_err(|e| format!("cannot make {}: {e}", d.display()))?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(d.join(".lock"))
        .map_err(|e| e.to_string())?;
    lock.try_lock()
        .map_err(|_| "another watchdog is already running".to_owned())?;

    let previous = read_report(state_root).ok().flatten();
    let max = opts.max_active_secs.filter(|m| *m > 0);
    let mut active_n = 0;
    let mut stuck = Vec::new();
    let mut requeued = 0;
    for lane in lanes(state_root)? {
        let q = WorkQueue::new(state_root, &lane);
        for path in q.active().map_err(|e| e.to_string())? {
            active_n += 1;
            let claim = q.claim_of(&path).ok().flatten();
            let taken = fs::metadata(path.with_extension("claim"))
                .or_else(|_| fs::metadata(&path))
                .and_then(|m| m.modified())
                .ok();
            let age = taken.map(|t| secs(opts.now).saturating_sub(secs(t)));
            let liveness = claim.as_ref().map(|c| c.worker.liveness());
            let mut reasons = Vec::new();
            if liveness == Some(Liveness::Gone) {
                reasons.push(Why::WorkerDead);
            }
            if let (Some(m), Some(a)) = (max, age) {
                if a > m {
                    reasons.push(Why::TooLong);
                }
            }
            if reasons.is_empty() {
                continue;
            }
            let order = WorkQueue::read_order(&path).ok();
            let mut s = Stuck {
                lane: lane.clone(),
                event_id: path
                    .file_stem()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                kind: order
                    .as_ref()
                    .map(|o| o.job.kind.clone())
                    .unwrap_or_default(),
                stage: order
                    .as_ref()
                    .map(|o| serde_json::to_value(o.stage).unwrap_or(Value::Null))
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default(),
                ticket: order
                    .as_ref()
                    .and_then(|o| o.job.payload.get("ticket"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                plan: order
                    .as_ref()
                    .and_then(|o| o.job.payload.get("plan"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                reasons,
                age_secs: age,
                worker: claim.as_ref().map(|c: &fabricate_core::worker::Claim| {
                    let ProcessId { pid, .. } = c.worker;
                    WorkerInfo {
                        pid,
                        state: match liveness {
                            Some(Liveness::Alive) => "alive",
                            Some(Liveness::Gone) => "gone",
                            _ => "unknown",
                        }
                        .into(),
                    }
                }),
                requeued: false,
            };
            // Only a worker proven gone: never alive, never unknown.
            if opts.requeue
                && liveness == Some(Liveness::Gone)
                && q.requeue(&path).map_err(|e| e.to_string())?
            {
                s.requeued = true;
                requeued += 1;
            }
            stuck.push(s);
        }
    }

    // Orders waiting with nobody to take them. After the requeue above, so
    // a requeued order that has no worker to go to is seen here too.
    let grace = opts.pending_grace_secs.filter(|g| *g > 0);
    let mut unserved = Vec::new();
    if let Some(g) = grace {
        for lane in lanes(state_root)? {
            let q = WorkQueue::new(state_root, &lane);
            let pend = q.pending().map_err(|e| e.to_string())?;
            let oldest = pend
                .iter()
                .filter_map(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
                .map(|t| secs(opts.now).saturating_sub(secs(t)))
                .max();
            let Some(oldest) = oldest.filter(|o| *o > g) else {
                continue;
            };
            let on_record = q.workers().map_err(|e| e.to_string())?.len();
            let running = q.running_workers().map_err(|e| e.to_string())?;
            if running > 0 {
                continue;
            }
            let mut kinds: Vec<String> = pend
                .iter()
                .filter_map(|p| WorkQueue::read_order(p).ok())
                .map(|o| o.job.kind)
                .collect();
            kinds.sort();
            kinds.dedup();
            unserved.push(Unserved {
                lane,
                pending: pend.len(),
                oldest_age_secs: oldest,
                kinds,
                workers_on_record: on_record,
                workers_running: running,
            });
        }
    }

    let before_lanes: Vec<&str> = previous
        .iter()
        .flat_map(|p| p.unserved.iter().map(|u| u.lane.as_str()))
        .collect();
    let new_unserved = unserved
        .iter()
        .any(|u| !before_lanes.contains(&u.lane.as_str()));
    let before: Vec<String> = previous
        .iter()
        .flat_map(|p| p.stuck.iter().filter(|s| !s.requeued).map(key))
        .collect();
    let news = new_unserved
        || stuck
            .iter()
            .any(|s| s.requeued || !before.contains(&key(s)));
    let mut report = Report {
        schema: SCHEMA.into(),
        checked_at: secs(opts.now),
        max_active_secs: max,
        requeue_enabled: opts.requeue,
        active: active_n,
        stuck,
        unserved,
        pending_grace_secs: grace,
        requeued,
        announced: false,
    };
    if news {
        let ev = Event::new(
            "watchdog.stuck",
            "watchdog",
            json!({
                "count": report.stuck.len(),
                "requeued": requeued,
                "stuck": report.stuck,
                "unserved": report.unserved,
                "report": report_path(state_root),
            }),
        )
        .map_err(|e| e.to_string())?;
        Inbox::open(state_root)
            .map_err(|e| e.to_string())?
            .emit(&ev)
            .map_err(|e| e.to_string())?;
        report.announced = true;
    }
    write_json_atomic(&report_path(state_root), &report).map_err(|e| e.to_string())?;
    Ok(report)
}
