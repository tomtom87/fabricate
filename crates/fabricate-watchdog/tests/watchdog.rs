#![cfg(unix)]
//! The outside watchdog (docs/watchdog.md, RULES §1): finds work orders
//! stuck active because their worker died (pid and start time recorded, so a
//! reused pid is no alibi) or running longer than a threshold. Reports; with
//! `requeue`, puts a dead worker's order back. Never kills a process, never
//! requeues an order whose worker is alive or unknown.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use fabricate_core::config::Stage;
use fabricate_core::event::Event;
use fabricate_core::procinfo::ProcessId;
use fabricate_core::worker::{Claim, WorkQueue};
use fabricate_watchdog::{read_report, report_path, Options, Report, Why};
use serde_json::{json, Value};

/// A test thread that forks (to make a process to kill) holds, for an
/// instant, a copy of every open descriptor, including another test's
/// watchdog lock. Real runs are single threaded; the tests take turns.
static FORK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn check(root: &Path, o: &Options) -> Result<Report, String> {
    let _g = FORK.lock().unwrap_or_else(|e| e.into_inner());
    fabricate_watchdog::check(root, o)
}

struct Rig {
    dir: tempfile::TempDir,
}

fn rig() -> Rig {
    Rig {
        dir: tempfile::tempdir().unwrap(),
    }
}

impl Rig {
    fn root(&self) -> &Path {
        self.dir.path()
    }
    fn queue(&self, lane: &str) -> WorkQueue {
        WorkQueue::new(self.root(), lane)
    }
    /// An order taken by this very process (alive).
    fn taken(&self, lane: &str, kind: &str) -> (WorkQueue, std::path::PathBuf) {
        let q = self.queue(lane);
        let job = Event::new(kind, "t", json!({"ticket": "T-1"})).unwrap();
        assert!(q.submit(Stage::Grill, &job).unwrap());
        let p = q.pending().unwrap().remove(0);
        let (active, _) = q.claim(&p).unwrap().unwrap();
        (q, active)
    }
    fn claim_as(&self, q: &WorkQueue, active: &Path, worker: ProcessId) {
        let _ = q;
        std::fs::write(
            active.with_extension("claim"),
            serde_json::to_vec(&Claim { worker }).unwrap(),
        )
        .unwrap();
    }
    fn events(&self) -> Vec<Value> {
        let d = self.root().join("inbox/events");
        let mut v: Vec<_> = std::fs::read_dir(d)
            .map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).collect())
            .unwrap_or_default();
        v.sort();
        v.iter()
            .map(|p| serde_json::from_str::<Value>(&std::fs::read_to_string(p).unwrap()).unwrap())
            .filter(|e| e["kind"] == "watchdog.stuck")
            .collect()
    }
}

fn dead_worker() -> ProcessId {
    let mut c = {
        let _g = FORK.lock().unwrap_or_else(|e| e.into_inner());
        Command::new("sh")
            .args(["-c", "read x"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let id = ProcessId::of(c.id());
    c.kill().unwrap();
    c.wait().unwrap();
    id
}

fn opts(max: Option<u64>, requeue: bool, later_secs: u64) -> Options {
    Options {
        max_active_secs: max,
        pending_grace_secs: None,
        requeue,
        now: SystemTime::now() + Duration::from_secs(later_secs),
    }
}

#[test]
fn nothing_active_is_a_clean_report_and_no_event() {
    let r = rig();
    let rep = check(r.root(), &opts(Some(60), false, 0)).unwrap();
    assert!(rep.stuck.is_empty());
    assert_eq!(rep.active, 0);
    assert!(!rep.announced);
    assert!(report_path(r.root()).ends_with("state/watchdog/report.json"));
    assert_eq!(read_report(r.root()).unwrap().unwrap(), rep);
    assert!(r.events().is_empty());
}

#[test]
fn a_live_worker_within_the_threshold_is_fine() {
    let r = rig();
    r.taken("grill", "plan.saved");
    let rep = check(r.root(), &opts(Some(3600), true, 10)).unwrap();
    assert_eq!(rep.active, 1);
    assert!(rep.stuck.is_empty());
    assert!(r.events().is_empty());
}

#[test]
fn an_order_whose_worker_died_is_reported_and_left_alone_by_default() {
    let r = rig();
    let (q, active) = r.taken("grill", "plan.saved");
    r.claim_as(&q, &active, dead_worker());
    let rep = check(r.root(), &opts(None, false, 0)).unwrap();
    assert_eq!(rep.stuck.len(), 1);
    let s = &rep.stuck[0];
    assert_eq!((s.lane.as_str(), s.kind.as_str()), ("grill", "plan.saved"));
    assert_eq!(s.reasons, vec![Why::WorkerDead]);
    assert_eq!(s.ticket.as_deref(), Some("T-1"));
    assert!(!s.requeued);
    assert_eq!(s.worker.as_ref().unwrap().state, "gone");
    assert!(active.exists(), "report only: the order is where it was");
    assert!(rep.announced);
    let ev = r.events();
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["payload"]["count"], 1);
    assert_eq!(ev[0]["payload"]["requeued"], 0);
    assert_eq!(ev[0]["payload"]["stuck"][0]["lane"], "grill");
}

#[test]
fn a_reused_pid_does_not_hide_a_dead_worker() {
    let r = rig();
    let (q, active) = r.taken("grill", "plan.saved");
    // The pid is alive (it is this process), but it is not the process that
    // took the order.
    r.claim_as(
        &q,
        &active,
        ProcessId {
            pid: std::process::id(),
            start: Some("a start time this process never had".into()),
        },
    );
    let rep = check(r.root(), &opts(None, false, 0)).unwrap();
    assert_eq!(rep.stuck[0].reasons, vec![Why::WorkerDead]);
}

#[test]
fn requeue_puts_a_dead_workers_order_back_and_only_that() {
    let r = rig();
    let (q, active) = r.taken("grill", "plan.saved");
    r.claim_as(&q, &active, dead_worker());
    // A second order, taken by a live worker, over the threshold.
    let (q2, active2) = r.taken("coder", "plan.approved");
    let rep = check(r.root(), &opts(Some(60), true, 600)).unwrap();
    assert_eq!(rep.stuck.len(), 2);
    let dead = rep.stuck.iter().find(|s| s.lane == "grill").unwrap();
    assert!(dead.requeued);
    assert!(q.pending().unwrap().len() == 1 && !active.exists());
    let slow = rep.stuck.iter().find(|s| s.lane == "coder").unwrap();
    assert_eq!(slow.reasons, vec![Why::TooLong]);
    assert!(
        !slow.requeued,
        "a slow worker that is alive is never requeued"
    );
    assert_eq!(slow.worker.as_ref().unwrap().state, "alive");
    assert!(active2.exists() && q2.pending().unwrap().is_empty());
    assert_eq!(rep.requeued, 1);
    let ev = r.events();
    assert_eq!(ev[0]["payload"]["requeued"], 1);
    // Next time the requeued order is no longer stuck.
    let again = check(r.root(), &opts(None, true, 0)).unwrap();
    assert!(again.stuck.is_empty());
}

#[test]
fn a_worker_that_cannot_be_identified_is_never_requeued() {
    let r = rig();
    let (q, active) = r.taken("grill", "plan.saved");
    // Start time unknown, pid alive: could be the worker, could be a reuse.
    r.claim_as(
        &q,
        &active,
        ProcessId {
            pid: std::process::id(),
            start: None,
        },
    );
    let rep = check(r.root(), &opts(Some(60), true, 600)).unwrap();
    assert_eq!(rep.stuck[0].reasons, vec![Why::TooLong]);
    assert_eq!(rep.stuck[0].worker.as_ref().unwrap().state, "unknown");
    assert!(!rep.stuck[0].requeued && active.exists());
    // And an order with no claim record at all (an older worker) likewise.
    std::fs::remove_file(active.with_extension("claim")).unwrap();
    let rep = check(r.root(), &opts(Some(60), true, 600)).unwrap();
    assert_eq!(rep.stuck[0].reasons, vec![Why::TooLong]);
    assert!(rep.stuck[0].worker.is_none());
    assert!(!rep.stuck[0].requeued && active.exists());
    // Within the threshold, neither is stuck.
    assert!(check(r.root(), &opts(Some(3600), true, 10))
        .unwrap()
        .stuck
        .is_empty());
}

#[test]
fn a_dead_worker_and_a_long_run_are_both_said() {
    let r = rig();
    let (q, active) = r.taken("grill", "plan.saved");
    r.claim_as(&q, &active, dead_worker());
    let rep = check(r.root(), &opts(Some(60), false, 600)).unwrap();
    assert_eq!(rep.stuck[0].reasons, vec![Why::WorkerDead, Why::TooLong]);
    assert!(rep.stuck[0].age_secs.unwrap() >= 590);
}

#[test]
fn a_threshold_of_zero_or_none_turns_the_age_check_off() {
    let r = rig();
    r.taken("grill", "plan.saved");
    for max in [None, Some(0)] {
        let rep = check(r.root(), &opts(max, false, 100_000)).unwrap();
        assert!(rep.stuck.is_empty(), "{max:?}");
    }
}

#[test]
fn the_same_problem_is_announced_once_not_every_run() {
    let r = rig();
    let (q, active) = r.taken("grill", "plan.saved");
    r.claim_as(&q, &active, dead_worker());
    assert!(check(r.root(), &opts(None, false, 0)).unwrap().announced);
    let again = check(r.root(), &opts(None, false, 0)).unwrap();
    assert_eq!(again.stuck.len(), 1, "still reported");
    assert!(!again.announced, "but not announced again");
    assert_eq!(r.events().len(), 1);
    // A new stuck order is news.
    let (q2, active2) = r.taken("coder", "plan.approved");
    r.claim_as(&q2, &active2, dead_worker());
    assert!(check(r.root(), &opts(None, false, 0)).unwrap().announced);
    assert_eq!(r.events().len(), 2);
}

#[test]
fn two_watchdogs_do_not_run_at_once() {
    let r = rig();
    let d = r.root().join("state/watchdog");
    std::fs::create_dir_all(&d).unwrap();
    let held = std::fs::File::create(d.join(".lock")).unwrap();
    held.lock().unwrap();
    let e = check(r.root(), &opts(None, false, 0)).unwrap_err();
    assert!(e.contains("already running"), "{e}");
}

// ---- pending orders with nobody working -------------------------------------

fn with_grace(grace: Option<u64>, later_secs: u64) -> Options {
    Options {
        pending_grace_secs: grace,
        ..opts(None, false, later_secs)
    }
}

impl Rig {
    fn queued(&self, lane: &str, kind: &str) -> WorkQueue {
        let q = self.queue(lane);
        let job = Event::new(kind, "t", json!({"plan": "plans/add.md"})).unwrap();
        assert!(q.submit(Stage::Code, &job).unwrap());
        q
    }
}

#[test]
fn orders_waiting_with_no_worker_running_are_reported_once_they_have_waited() {
    let r = rig();
    let q = r.queued("coder", "plan.approved");
    r.queued("coder", "code.failed");
    // Within the grace period: nobody has had time to start yet.
    assert!(check(r.root(), &with_grace(Some(300), 10))
        .unwrap()
        .unserved
        .is_empty());
    // Past it, with no worker on record at all.
    let rep = check(r.root(), &with_grace(Some(300), 600)).unwrap();
    assert_eq!(rep.unserved.len(), 1);
    let u = &rep.unserved[0];
    assert_eq!((u.lane.as_str(), u.pending), ("coder", 2));
    assert!(u.oldest_age_secs >= 590);
    assert_eq!((u.workers_on_record, u.workers_running), (0, 0));
    assert_eq!(
        u.kinds,
        vec!["code.failed".to_owned(), "plan.approved".to_owned()]
    );
    // Report only: nothing was moved, nothing started.
    assert_eq!(q.pending().unwrap().len(), 2);
    assert!(rep.announced);
    let ev = r.events();
    assert_eq!(ev[0]["payload"]["unserved"][0]["lane"], "coder");
    assert_eq!(
        ev[0]["payload"]["count"], 0,
        "no stuck active order, one unserved lane"
    );
}

#[test]
fn a_worker_that_is_running_means_the_lane_is_served() {
    let r = rig();
    let q = r.queued("coder", "plan.approved");
    let _guard = q.register_worker().unwrap();
    let rep = check(r.root(), &with_grace(Some(300), 100_000)).unwrap();
    assert!(rep.unserved.is_empty());
    assert!(r.events().is_empty());
}

#[test]
fn a_worker_on_record_that_is_gone_does_not_serve_the_lane() {
    let r = rig();
    let q = r.queued("coder", "plan.approved");
    let dead = dead_worker();
    let d = r.root().join("state/work/coder/workers");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join(format!("{}.json", dead.pid)),
        serde_json::to_vec(&dead).unwrap(),
    )
    .unwrap();
    let rep = check(r.root(), &with_grace(Some(300), 600)).unwrap();
    let u = &rep.unserved[0];
    assert_eq!((u.workers_on_record, u.workers_running), (1, 0));
    drop(q);
}

#[test]
fn the_pending_check_can_be_turned_off_and_does_not_look_at_empty_lanes() {
    let r = rig();
    r.queued("coder", "plan.approved");
    for g in [None, Some(0)] {
        assert!(check(r.root(), &with_grace(g, 100_000))
            .unwrap()
            .unserved
            .is_empty());
    }
    let r2 = rig();
    // An active order only (its worker is alive): not an unserved lane.
    r2.taken("grill", "plan.saved");
    assert!(check(r2.root(), &with_grace(Some(1), 100_000))
        .unwrap()
        .unserved
        .is_empty());
}

#[test]
fn an_unserved_lane_is_announced_once_and_a_requeued_order_can_land_in_one() {
    let r = rig();
    r.queued("coder", "plan.approved");
    assert!(
        check(r.root(), &with_grace(Some(300), 600))
            .unwrap()
            .announced
    );
    let again = check(r.root(), &with_grace(Some(300), 600)).unwrap();
    assert_eq!(again.unserved.len(), 1, "still reported");
    assert!(!again.announced);
    assert_eq!(r.events().len(), 1);

    // A dead worker's order, requeued with nobody left to take it, is
    // pending in a lane with no worker: the same run says so.
    let r = rig();
    let (q, active) = r.taken("coder", "plan.approved");
    r.claim_as(&q, &active, dead_worker());
    let rep = check(
        r.root(),
        &Options {
            requeue: true,
            ..with_grace(Some(300), 600)
        },
    )
    .unwrap();
    assert_eq!(rep.requeued, 1);
    assert_eq!(rep.unserved.len(), 1);
    assert_eq!(rep.unserved[0].pending, 1);
}
