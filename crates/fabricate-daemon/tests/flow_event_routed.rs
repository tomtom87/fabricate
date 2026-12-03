//! Flow scenario F1: an event is emitted, routed, and observed as state.
//!
//! This drives the real `fabricated` binary end to end, as an operator or
//! a hook would. See docs/flow/F1-event-routed.md.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;

const BIN: &str = env!("CARGO_BIN_EXE_fabricated");

const CONFIG: &str = r#"
[factory]
name = "flow-f1"
state_root = "state"

[[lanes]]
name = "coder"
slots = 1

[[routes]]
kind = "spec.saved"
lane = "coder"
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

fn coder_queue(cfg: &Path) -> Vec<serde_json::Value> {
    let state = json(&run(cfg, &["state"]));
    let lanes = state["lanes"].as_array().unwrap();
    let coder = lanes.iter().find(|l| l["lane"] == "coder").unwrap();
    coder["queued"].as_array().unwrap().clone()
}

#[test]
fn f1_emit_drain_state() {
    let (dir, cfg) = factory();
    let emitted = json(&run(
        &cfg,
        &["emit", "spec.saved", "--payload", r#"{"spec":"001-hello"}"#],
    ));
    let id = emitted["event_id"].as_str().unwrap().to_owned();

    // Before drain: pending in the inbox, nothing queued.
    assert!(dir
        .path()
        .join(format!("state/inbox/events/event-{id}.json"))
        .exists());
    assert!(coder_queue(&cfg).is_empty());

    let drained = run(&cfg, &["drain"]);
    let lines: Vec<_> = drained.lines().map(json).collect();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["outcome"], "routed");
    assert_eq!(lines[0]["lane"], "coder");
    assert_eq!(lines[0]["event_id"], id.as_str());

    // After: the job is lane state, and the event is archived.
    let q = coder_queue(&cfg);
    assert_eq!(q.len(), 1);
    assert_eq!(q[0]["event_id"], id.as_str());
    assert_eq!(q[0]["kind"], "spec.saved");
    assert!(dir
        .path()
        .join(format!("state/inbox/processed/event-{id}.json"))
        .exists());
}

#[test]
fn f1_unroutable_event_is_rejected_and_queues_nothing() {
    let (dir, cfg) = factory();
    let id = json(&run(&cfg, &["emit", "issue.opened"]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let out = json(&run(&cfg, &["drain"]));
    assert_eq!(out["outcome"], "rejected");
    assert!(coder_queue(&cfg).is_empty());
    assert!(dir
        .path()
        .join(format!("state/inbox/rejected/event-{id}.json"))
        .exists());
}

/// Kills the daemon even if an assertion fails.
struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn f1_running_daemon_routes_on_the_filesystem_event() {
    let (_dir, cfg) = factory();
    // An event that arrived while the daemon was down is picked up at start.
    let early = json(&run(&cfg, &["emit", "spec.saved"]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let mut child = Command::new(BIN)
        .arg("--config")
        .arg(&cfg)
        .arg("run")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let _daemon = Daemon(child);

    // Read daemon output on a thread so the test can bound its wait.
    // (The bound is a test-harness watchdog, not part of the factory.)
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let next = || {
        json(
            &rx.recv_timeout(std::time::Duration::from_secs(20))
                .expect("daemon went quiet"),
        )
    };

    let first = next();
    assert_eq!(first["outcome"], "routed");
    assert_eq!(first["event_id"], early.as_str());
    assert_eq!(next()["status"], "ready");

    let live = json(&run(&cfg, &["emit", "spec.saved"]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let routed = next();
    assert_eq!(routed["outcome"], "routed");
    assert_eq!(routed["event_id"], live.as_str());

    let ids: Vec<_> = coder_queue(&cfg)
        .iter()
        .map(|j| j["event_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids, vec![early, live]);
}
