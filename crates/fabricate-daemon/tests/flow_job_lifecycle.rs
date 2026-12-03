//! Flow scenario F2: a job is queued, claimed by a worker slot, finished,
//! and the next queued job is claimed.
//!
//! Drives the real `fabricated` binary. See docs/flow/F2-job-lifecycle.md.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;

const BIN: &str = env!("CARGO_BIN_EXE_fabricated");

const CONFIG: &str = r#"
[factory]
name = "flow-f2"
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

fn factory() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(&cfg, CONFIG).unwrap();
    (dir, cfg)
}

fn run(cfg: &Path, args: &[&str]) -> String {
    let out = Command::new(BIN)
        .arg("--config")
        .arg(cfg)
        .args(args)
        .output()
        .expect("spawn fabricated");
    assert!(
        out.status.success(),
        "fabricated {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn json(s: &str) -> serde_json::Value {
    serde_json::from_str(s.trim()).unwrap_or_else(|e| panic!("bad json {s:?}: {e}"))
}

fn emit(cfg: &Path, kind: &str) -> String {
    json(&run(cfg, &["emit", kind]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// (event id, slot) of the lane's running jobs, and ids of its queued jobs.
type LaneView = (Vec<(String, u64)>, Vec<String>);

fn lane(cfg: &Path, name: &str) -> LaneView {
    let state = json(&run(cfg, &["state"]));
    let l = state["lanes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["lane"] == name)
        .unwrap()
        .clone();
    let running = l["running"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| {
            (
                j["event_id"].as_str().unwrap().to_owned(),
                j["slot"].as_u64().unwrap(),
            )
        })
        .collect();
    let queued = l["queued"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j["event_id"].as_str().unwrap().to_owned())
        .collect();
    (running, queued)
}

fn finished_record(dir: &Path, lane: &str, id: &str) -> serde_json::Value {
    let p = dir.join(format!("root/state/finished/{lane}/{id}.json"));
    json(&std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display())))
}

#[test]
fn f2_queue_claim_finish_next() {
    let (dir, cfg) = factory();
    let a = emit(&cfg, "spec.saved");
    let b = emit(&cfg, "spec.saved");
    run(&cfg, &["drain"]);

    // A holds the only slot; B waits.
    assert_eq!(lane(&cfg, "coder"), (vec![(a.clone(), 0)], vec![b.clone()]));

    // A worker reports A finished. Nothing changes until the event is handled.
    let fin = json(&run(&cfg, &["finish", "coder", &a]));
    assert_eq!(fin["kind"], "job.finished");
    assert_eq!(lane(&cfg, "coder"), (vec![(a.clone(), 0)], vec![b.clone()]));

    // Handling it frees the slot and B is claimed.
    let out: Vec<_> = run(&cfg, &["drain"]).lines().map(json).collect();
    let finished = out
        .iter()
        .find(|l| l["outcome"] == "finished")
        .expect("finished outcome");
    assert_eq!(finished["event_id"], a.as_str());
    assert_eq!(finished["status"], "ok");
    assert_eq!(finished["claimed"][0]["event_id"], b.as_str());
    assert_eq!(lane(&cfg, "coder"), (vec![(b.clone(), 0)], vec![]));
    assert_eq!(finished_record(dir.path(), "coder", &a)["status"], "ok");

    // B fails: the slot is free and the failure is on record.
    run(&cfg, &["finish", "coder", &b, "--status", "failed"]);
    run(&cfg, &["drain"]);
    assert_eq!(lane(&cfg, "coder"), (vec![], vec![]));
    assert_eq!(finished_record(dir.path(), "coder", &b)["status"], "failed");
}

#[test]
fn f2_a_two_slot_lane_runs_two_jobs_and_refills_the_slot_that_freed() {
    let (_dir, cfg) = factory();
    let ids: Vec<_> = (0..3).map(|_| emit(&cfg, "ci.finished")).collect();
    run(&cfg, &["drain"]);
    assert_eq!(
        lane(&cfg, "ci"),
        (
            vec![(ids[0].clone(), 0), (ids[1].clone(), 1)],
            vec![ids[2].clone()]
        )
    );
    run(&cfg, &["finish", "ci", &ids[0]]);
    run(&cfg, &["drain"]);
    assert_eq!(
        lane(&cfg, "ci"),
        (vec![(ids[1].clone(), 1), (ids[2].clone(), 0)], vec![])
    );
}

#[test]
fn f2_finishing_a_job_that_is_not_running_is_rejected() {
    let (dir, cfg) = factory();
    let a = emit(&cfg, "spec.saved");
    run(&cfg, &["drain"]);
    let id = json(&run(&cfg, &["finish", "coder", "no-such-job"]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let out = json(run(&cfg, &["drain"]).lines().next().unwrap());
    assert_eq!(out["outcome"], "rejected");
    assert!(out["reason"].as_str().unwrap().contains("not running"));
    assert!(dir
        .path()
        .join(format!("root/inbox/rejected/event-{id}.json"))
        .exists());
    assert_eq!(
        lane(&cfg, "coder"),
        (vec![(a, 0)], vec![]),
        "A is untouched"
    );
}

/// Kills the daemon even if an assertion fails.
struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A running daemon whose output lines can be waited on.
struct Running {
    _daemon: Daemon,
    rx: mpsc::Receiver<String>,
}

impl Running {
    fn start(cfg: &Path) -> Self {
        let mut child = Command::new(BIN)
            .arg("--config")
            .arg(cfg)
            .arg("run")
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let daemon = Daemon(child);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Running {
            _daemon: daemon,
            rx,
        }
    }

    /// Wait until every predicate has matched some output line, in any
    /// order (the daemon's lines for different events can interleave).
    fn wait_for_all(
        &self,
        preds: &[&dyn Fn(&serde_json::Value) -> bool],
    ) -> Vec<serde_json::Value> {
        let mut found: Vec<Option<serde_json::Value>> = vec![None; preds.len()];
        while found.iter().any(Option::is_none) {
            let line = json(
                &self
                    .rx
                    .recv_timeout(std::time::Duration::from_secs(20))
                    .expect("daemon went quiet"),
            );
            for (slot, pred) in found.iter_mut().zip(preds) {
                if slot.is_none() && pred(&line) {
                    *slot = Some(line.clone());
                }
            }
        }
        found.into_iter().map(Option::unwrap).collect()
    }

    /// Wait for the next output line matching `pred`. The 20s bound is a
    /// harness watchdog, not part of the factory.
    fn next_where(&self, pred: &dyn Fn(&serde_json::Value) -> bool) -> serde_json::Value {
        loop {
            let line = json(
                &self
                    .rx
                    .recv_timeout(std::time::Duration::from_secs(20))
                    .expect("daemon went quiet"),
            );
            if pred(&line) {
                return line;
            }
        }
    }
}

#[test]
fn f2_a_running_daemon_claims_and_hands_over_on_events_alone() {
    let (_dir, cfg) = factory();
    let d = Running::start(&cfg);
    d.next_where(&|l| l["status"] == "ready");

    let a = emit(&cfg, "spec.saved");
    let b = emit(&cfg, "spec.saved");
    // Wait until A holds the slot AND B has been routed behind it. Either
    // line can come first, and checking state before both would race.
    let seen = d.wait_for_all(&[
        &|l| l["outcome"] == "scheduled" && !l["claimed"].as_array().unwrap().is_empty(),
        &|l| l["outcome"] == "routed" && l["event_id"] == b.as_str(),
    ]);
    assert_eq!(seen[0]["claimed"][0]["event_id"], a.as_str());
    assert_eq!(seen[0]["claimed"][0]["slot"], 0);
    assert_eq!(lane(&cfg, "coder"), (vec![(a.clone(), 0)], vec![b.clone()]));

    run(&cfg, &["finish", "coder", &a]);
    let fin = d.next_where(&|l| l["outcome"] == "finished");
    assert_eq!(fin["event_id"], a.as_str());
    assert_eq!(fin["claimed"][0]["event_id"], b.as_str());
    assert_eq!(lane(&cfg, "coder"), (vec![(b, 0)], vec![]));
}

#[test]
fn f2_a_restart_wakes_jobs_left_waiting() {
    let (dir, cfg) = factory();
    // State as a previous daemon left it: a job queued, none running, and
    // no job.queued event to wake anyone.
    std::fs::create_dir_all(dir.path().join("root/state/lanes")).unwrap();
    std::fs::write(
        dir.path().join("root/state/lanes/coder.json"),
        r#"{"lane":"coder","slots":1,"queued":[{"event_id":"left-behind","kind":"spec.saved","source":"t"}]}"#,
    )
    .unwrap();
    let d = Running::start(&cfg);
    let sched = d.next_where(&|l| {
        l["outcome"] == "scheduled" && !l["claimed"].as_array().unwrap().is_empty()
    });
    assert_eq!(sched["claimed"][0]["event_id"], "left-behind");
    d.next_where(&|l| l["status"] == "ready");
    assert_eq!(
        lane(&cfg, "coder"),
        (vec![("left-behind".to_owned(), 0)], vec![])
    );
}
