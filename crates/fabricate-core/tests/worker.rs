#![cfg(unix)]
//! Work runs outside the dispatcher: a staged lane's claim becomes a work
//! order, a worker claims it, does it, and reports by events.

mod common;
use common::script;

use fabricate_core::config::{Config, Stage};
use fabricate_core::dispatcher::{Dispatcher, Outcome};
use fabricate_core::event::Event;
use fabricate_core::worker::{self, WorkQueue};
use serde_json::json;

fn rig(reviewer_body: &str) -> (tempfile::TempDir, tempfile::TempDir, Config) {
    let dir = tempfile::tempdir().unwrap();
    let co = dir.path().join("checkout");
    for d in ["specs", "plans", "src", "tests"] {
        std::fs::create_dir_all(co.join(d)).unwrap();
    }
    std::fs::write(
        co.join("specs/s.md"),
        "# s: S\nBehaviour: b.\nWiring: none\nFiles:\n- src/a.rs\n- tests/a.rs\n\n## Tests\nAcceptance: tests/a.rs::t_new\nNew: tests/a.rs::t_new\nUpdate: none\n",
    )
    .unwrap();
    std::fs::write(
        co.join("plans/s.md"),
        "# Plan: s\nSpec: specs/s.md\n\n## Steps\n1. Do it.\n",
    )
    .unwrap();
    std::fs::write(co.join("src/a.rs"), "\n").unwrap();
    std::fs::write(co.join("tests/a.rs"), "\n").unwrap();
    let tools = tempfile::tempdir().unwrap();
    let rev = script(tools.path(), "reviewer", reviewer_body);
    let toml = format!(
        r#"
[factory]
name = "w"
state_root = "{root}/state"
[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "{co}"
[grill]
reviewer = ["{rev}"]
[[lanes]]
name = "grill"
slots = 1
stage = "grill"
[[lanes]]
name = "coder"
slots = 1
[[routes]]
kind = "plan.saved"
lane = "grill"
[[routes]]
kind = "plan.*"
lane = "coder"
"#,
        root = dir.path().display(),
        co = co.display(),
        rev = rev.display()
    );
    (dir, tools, Config::from_toml_str(&toml).unwrap())
}

const PASS: &str = "[ -z \"$FABRICATE_GRILL_ROUND\" ] && exit 0\ncat >/dev/null\necho '{\"pass\": true, \"objections\": []}'";

fn running(d: &Dispatcher, lane: &str) -> usize {
    d.lanes()
        .snapshot()
        .unwrap()
        .into_iter()
        .find(|l| l.lane == lane)
        .unwrap()
        .running
        .len()
}

#[test]
fn the_dispatcher_hands_staged_work_to_a_worker_and_does_not_run_it() {
    let (_d, _t, cfg) = rig(PASS);
    let disp = Dispatcher::open(&cfg).unwrap();
    disp.inbox()
        .emit(&Event::new("plan.saved", "t", json!({"plan": "plans/s.md"})).unwrap())
        .unwrap();
    let outs = disp.drain().unwrap();
    assert!(
        outs.iter().any(|o| matches!(o, Outcome::Dispatched { lane, stage: Stage::Grill, .. } if lane == "grill")),
        "{outs:?}"
    );
    // Nothing ran: the job still holds its slot and the order waits.
    assert_eq!(running(&disp, "grill"), 1);
    let q = WorkQueue::new(&cfg.factory.state_root, "grill");
    assert_eq!(q.pending().unwrap().len(), 1);
    assert!(!cfg.factory.state_root.join("state/plans/s.json").exists());

    // A worker (any process; it takes no writer lock) does it and reports.
    let reports = worker::drain(&cfg, "grill").unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].result, "plan.approved");
    assert!(q.pending().unwrap().is_empty());
    assert_eq!(q.done().unwrap().len(), 1);

    // The dispatcher sees the reports as events: slot freed, result routed.
    disp.drain().unwrap();
    assert_eq!(running(&disp, "grill"), 0);
    assert_eq!(running(&disp, "coder"), 1);
}

#[test]
fn a_work_order_is_claimed_by_exactly_one_worker() {
    let (_d, _t, cfg) = rig(PASS);
    let disp = Dispatcher::open(&cfg).unwrap();
    disp.inbox()
        .emit(&Event::new("plan.saved", "t", json!({"plan": "plans/s.md"})).unwrap())
        .unwrap();
    disp.drain().unwrap();
    let q = WorkQueue::new(&cfg.factory.state_root, "grill");
    let order = q.pending().unwrap().remove(0);
    let first = q.claim(&order).unwrap();
    let second = q.claim(&order).unwrap();
    assert!(first.is_some() && second.is_none());
}

#[test]
fn a_replayed_claim_does_not_queue_the_work_twice() {
    let (_d, _t, cfg) = rig(PASS);
    let q = WorkQueue::new(&cfg.factory.state_root, "grill");
    let job = Event::new("plan.saved", "t", json!({"plan": "plans/s.md"})).unwrap();
    assert!(q.submit(Stage::Grill, &job).unwrap());
    assert!(!q.submit(Stage::Grill, &job).unwrap());
    assert_eq!(q.pending().unwrap().len(), 1);
}

#[test]
fn a_slow_reviewer_does_not_hold_the_dispatcher() {
    // The reviewer blocks until a gate file appears. While it does, the
    // dispatcher keeps routing other work.
    let gate = tempfile::tempdir().unwrap();
    let g = gate.path().join("gate");
    assert!(std::process::Command::new("mkfifo")
        .arg(&g)
        .status()
        .unwrap()
        .success());
    // Opening a FIFO to read blocks until the test opens it to write.
    let body = format!(
        "[ -z \"$FABRICATE_GRILL_ROUND\" ] && exit 0\ncat >/dev/null\ncat '{}' >/dev/null\necho '{{\"pass\": true, \"objections\": []}}'",
        g.display()
    );
    let (_d, _t, cfg) = rig(&body);
    let disp = Dispatcher::open(&cfg).unwrap();
    disp.inbox()
        .emit(&Event::new("plan.saved", "t", json!({"plan": "plans/s.md"})).unwrap())
        .unwrap();
    disp.drain().unwrap();
    let c2 = cfg.clone();
    let w = std::thread::spawn(move || worker::drain(&c2, "grill").unwrap());
    // The dispatcher is free: another event is routed at once.
    disp.inbox()
        .emit(&Event::new("plan.other", "t", json!({})).unwrap())
        .unwrap();
    let outs = disp.drain().unwrap();
    assert!(
        outs.iter()
            .any(|o| matches!(o, Outcome::Routed { lane, .. } if lane == "coder")),
        "{outs:?}"
    );
    std::fs::write(&g, "go").unwrap();
    let reports = w.join().unwrap();
    assert_eq!(reports[0].result, "plan.approved");
}
