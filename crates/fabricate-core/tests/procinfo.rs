#![cfg(unix)]
//! Process identity for the watchdog: a pid plus its start time, so a pid
//! the OS has reused for another process does not pass for the worker that
//! died. And the worker's claim record that carries it.

use std::process::{Command, Stdio};

use fabricate_core::config::Stage;
use fabricate_core::event::Event;
use fabricate_core::procinfo::{self, Liveness, ProcessId};
use fabricate_core::worker::{WorkQueue, WorkReport};
use serde_json::json;

#[test]
fn a_running_process_has_a_start_time_and_this_one_is_alive() {
    let me = ProcessId::current();
    assert_eq!(me.pid, std::process::id());
    let start = me.start.clone().expect("a start time on this platform");
    assert!(!start.is_empty());
    assert_eq!(
        procinfo::start_time(me.pid).as_deref(),
        Some(start.as_str())
    );
    assert_eq!(me.liveness(), Liveness::Alive);
}

#[test]
fn a_process_that_has_exited_is_gone() {
    let mut child = Command::new("sh")
        .args(["-c", "read x"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let id = ProcessId::of(child.id());
    assert!(id.start.is_some());
    assert_eq!(id.liveness(), Liveness::Alive);
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(id.liveness(), Liveness::Gone);
}

#[test]
fn a_reused_pid_with_another_start_time_is_not_the_same_process() {
    let me = ProcessId::current();
    let fake = ProcessId {
        pid: me.pid,
        start: Some("some other start time".into()),
    };
    assert_eq!(fake.liveness(), Liveness::Gone);
}

#[test]
fn without_a_recorded_start_a_live_pid_is_unknown_not_dead() {
    let me = ProcessId {
        pid: std::process::id(),
        start: None,
    };
    assert_eq!(me.liveness(), Liveness::Unknown);
    // A pid nobody has is gone whatever was recorded.
    let nobody = ProcessId {
        pid: 4_194_000,
        start: None,
    };
    assert_eq!(nobody.liveness(), Liveness::Gone);
}

fn queue_with_one() -> (tempfile::TempDir, WorkQueue) {
    let dir = tempfile::tempdir().unwrap();
    let q = WorkQueue::new(dir.path(), "grill");
    let job = Event::new("plan.saved", "t", json!({"plan": "plans/s.md"})).unwrap();
    assert!(q.submit(Stage::Grill, &job).unwrap());
    (dir, q)
}

#[test]
fn claiming_an_order_records_who_took_it() {
    let (_d, q) = queue_with_one();
    let p = q.pending().unwrap().remove(0);
    let (active, order) = q.claim(&p).unwrap().unwrap();
    let claim = q.claim_of(&active).unwrap().expect("a claim record");
    assert_eq!(claim.worker, ProcessId::current());
    assert_eq!(order.job.kind, "plan.saved");
    // The sidecar is not an order: listings do not show it.
    assert_eq!(q.active().unwrap(), vec![active.clone()]);
    // Finishing the order drops it.
    let report = WorkReport {
        lane: "grill".into(),
        event_id: order.job.id.clone(),
        stage: Stage::Grill,
        result: "plan.approved".into(),
        detail: json!({}),
    };
    q.complete(&active, &report).unwrap();
    assert!(q.claim_of(&active).unwrap().is_none());
    assert!(q.active().unwrap().is_empty());
}

#[test]
fn a_dead_workers_order_goes_back_to_pending_once() {
    let (_d, q) = queue_with_one();
    let p = q.pending().unwrap().remove(0);
    let (active, _) = q.claim(&p).unwrap().unwrap();
    assert!(q.requeue(&active).unwrap());
    assert_eq!(q.pending().unwrap(), vec![p.clone()]);
    assert!(q.active().unwrap().is_empty());
    assert!(
        q.claim_of(&active).unwrap().is_none(),
        "the old claim is dropped"
    );
    // Nothing left to requeue: not an error.
    assert!(!q.requeue(&active).unwrap());
    // It can be taken again, by a new worker.
    assert!(q.claim(&p).unwrap().is_some());
}

#[test]
fn an_order_that_was_finished_meanwhile_is_not_requeued() {
    let (_d, q) = queue_with_one();
    let p = q.pending().unwrap().remove(0);
    let (active, _) = q.claim(&p).unwrap().unwrap();
    // A report in done/ means the worker got as far as finishing.
    let done = active.parent().unwrap().parent().unwrap().join("done");
    std::fs::create_dir_all(&done).unwrap();
    std::fs::write(done.join(active.file_name().unwrap()), "{}").unwrap();
    assert!(!q.requeue(&active).unwrap());
    assert!(q.pending().unwrap().is_empty());
}

#[test]
fn a_worker_registers_while_it_runs_and_unregisters_when_it_stops() {
    let dir = tempfile::tempdir().unwrap();
    let q = WorkQueue::new(dir.path(), "grill");
    assert!(q.workers().unwrap().is_empty());
    {
        let _guard = q.register_worker().unwrap();
        let w = q.workers().unwrap();
        assert_eq!(w.len(), 1);
        assert_eq!(w[0], ProcessId::current());
        // Registering again (a second guard in one process) is harmless.
        let _again = q.register_worker().unwrap();
        assert_eq!(q.workers().unwrap().len(), 1);
    }
    assert!(
        q.workers().unwrap().is_empty(),
        "a clean stop leaves no record"
    );
    // The registrations are not orders.
    assert!(q.pending().unwrap().is_empty() && q.active().unwrap().is_empty());
}

#[test]
fn a_crashed_workers_registration_is_there_but_does_not_count_as_running() {
    let dir = tempfile::tempdir().unwrap();
    let q = WorkQueue::new(dir.path(), "grill");
    let mut child = Command::new("sh")
        .args(["-c", "read x"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let dead = ProcessId::of(child.id());
    let d = dir.path().join("state/work/grill/workers");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join(format!("{}.json", dead.pid)),
        serde_json::to_vec(&dead).unwrap(),
    )
    .unwrap();
    let _live = q.register_worker().unwrap();
    assert_eq!(q.workers().unwrap().len(), 2, "both are on record");
    assert_eq!(
        q.running_workers().unwrap(),
        2,
        "the child is still running"
    );
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(q.running_workers().unwrap(), 1, "only this process now");
}

#[test]
fn a_registration_that_cannot_be_told_from_a_reused_pid_counts_as_running() {
    let dir = tempfile::tempdir().unwrap();
    let q = WorkQueue::new(dir.path(), "grill");
    let d = dir.path().join("state/work/grill/workers");
    std::fs::create_dir_all(&d).unwrap();
    let id = ProcessId {
        pid: std::process::id(),
        start: None,
    };
    std::fs::write(d.join("1.json"), serde_json::to_vec(&id).unwrap()).unwrap();
    // Unknown is not gone: the watchdog must not cry "no worker".
    assert_eq!(q.running_workers().unwrap(), 1);
}
