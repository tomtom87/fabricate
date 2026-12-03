//! Flow scenario F3: only one process writes lane state, and `emit`,
//! `finish` and `state` stay safe alongside a running daemon.
//!
//! Real processes, real files. See docs/flow/F3-single-writer.md.

mod common;

use std::collections::BTreeSet;
use std::path::Path;

use common::*;

const CONFIG: &str = r#"
[factory]
name = "flow-f3"
state_root = "root"

[[lanes]]
name = "coder"
slots = 1

[[lanes]]
name = "ci"
slots = 2

[[routes]]
kind = "spec.saved"
lane = "coder"

[[routes]]
kind = "ci.*"
lane = "ci"
"#;

fn lane_ids(cfg: &Path, lane: &str) -> (Vec<String>, Vec<String>) {
    let state = json(&run(cfg, &["state"]));
    let l = state["lanes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["lane"] == lane)
        .unwrap()
        .clone();
    let ids = |k: &str| {
        l[k].as_array()
            .unwrap()
            .iter()
            .map(|j| j["event_id"].as_str().unwrap().to_owned())
            .collect()
    };
    (ids("running"), ids("queued"))
}

#[test]
fn f3_a_second_daemon_is_refused_and_names_the_holder() {
    let (_dir, cfg) = factory(CONFIG);
    let d = Running::start(&cfg);
    d.next_where(&|l| l["status"] == "ready");

    let second = run_raw(&cfg, &["run"]);
    assert!(!second.status.success());
    let err = String::from_utf8_lossy(&second.stderr);
    assert!(err.contains("already being written"), "{err}");
    assert!(err.contains(&format!("pid {}", d.pid())), "{err}");
}

#[test]
fn f3_drain_is_refused_while_a_daemon_runs_and_does_not_block() {
    let (_dir, cfg) = factory(CONFIG);
    let d = Running::start(&cfg);
    d.next_where(&|l| l["status"] == "ready");
    emit(&cfg, "spec.saved");
    let out = run_raw(&cfg, &["drain"]); // returns at once, or the harness fails it
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("already being written"));
}

#[test]
fn f3_a_killed_daemon_leaves_no_stale_lock() {
    let (_dir, cfg) = factory(CONFIG);
    let mut d = Running::start(&cfg);
    d.next_where(&|l| l["status"] == "ready");
    d.daemon.0.kill().unwrap(); // SIGKILL: no chance to clean up
    d.daemon.0.wait().unwrap();

    run(&cfg, &["drain"]); // the OS dropped the lock with the process
    let again = Running::start(&cfg);
    again.next_where(&|l| l["status"] == "ready");
}

#[test]
fn f3_state_is_read_only_and_creates_nothing() {
    let (dir, cfg) = factory(CONFIG);
    let state = json(&run(&cfg, &["state"]));
    assert_eq!(state["lanes"].as_array().unwrap().len(), 2);
    assert_eq!(state["lanes"][0]["slots"], 1);
    assert!(!dir.path().join("root/state").exists());
}

#[test]
fn f3_concurrent_emit_state_and_finish_are_safe_alongside_the_daemon() {
    let (dir, cfg) = factory(CONFIG);
    let d = Running::start(&cfg);
    d.next_where(&|l| l["status"] == "ready");

    // 8 emitter processes in parallel, 5 events each, while 4 readers call
    // `state` in a loop. Every `state` must be whole, valid JSON.
    const EMITTERS: usize = 8;
    const EACH: usize = 5;
    let done = std::sync::atomic::AtomicBool::new(false);
    let emitted: BTreeSet<String> = std::thread::scope(|s| {
        let readers: Vec<_> = (0..4)
            .map(|_| {
                s.spawn(|| {
                    let mut reads = 0;
                    while !done.load(std::sync::atomic::Ordering::Relaxed) {
                        let st = json(&run(&cfg, &["state"]));
                        assert_eq!(st["lanes"].as_array().unwrap().len(), 2);
                        reads += 1;
                    }
                    reads
                })
            })
            .collect();
        let emitters: Vec<_> = (0..EMITTERS)
            .map(|_| {
                s.spawn(|| {
                    (0..EACH)
                        .map(|_| emit(&cfg, "spec.saved"))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let ids = emitters
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect();
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        let reads: usize = readers.into_iter().map(|h| h.join().unwrap()).sum();
        assert!(reads > 0, "readers never ran");
        ids
    });
    assert_eq!(emitted.len(), EMITTERS * EACH, "event ids must be unique");

    // The daemon routes every one exactly once: nothing lost, nothing doubled.
    let mut routed = BTreeSet::new();
    while routed.len() < emitted.len() {
        let line = d.next_where(&|l| l["outcome"] == "routed");
        assert_eq!(line["new_job"], true, "a job was queued twice: {line}");
        assert!(routed.insert(line["event_id"].as_str().unwrap().to_owned()));
    }
    assert_eq!(routed, emitted);
    let (running, queued) = lane_ids(&cfg, "coder");
    assert_eq!(running.len(), 1);
    let all: BTreeSet<_> = running.iter().chain(&queued).cloned().collect();
    assert_eq!(all, emitted);

    // Finish them one at a time, from separate processes, while the daemon
    // hands each slot to the next job.
    for n in 0..emitted.len() {
        let (running, queued) = lane_ids(&cfg, "coder");
        assert_eq!((running.len(), queued.len()), (1, emitted.len() - n - 1));
        run(&cfg, &["finish", "coder", &running[0]]);
        let fin = d.next_where(&|l| l["outcome"] == "finished");
        assert_eq!(fin["event_id"], running[0].as_str());
    }
    assert_eq!(lane_ids(&cfg, "coder"), (vec![], vec![]));
    let finished = std::fs::read_dir(dir.path().join("root/state/finished/coder"))
        .unwrap()
        .count();
    assert_eq!(finished, emitted.len());
}
