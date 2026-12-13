//! Flow scenario F20: local-only metrics and the event log tail, derived
//! from the inbox audit trail. `metrics` summarizes the events in
//! `events/` and `processed/` plus the count of `rejected/`; `log` tails
//! the last events. Both are read-only and take no lock, so they are safe
//! next to a running daemon.

mod common;

use common::*;

const CONFIG: &str = r#"
[factory]
name = "flow-f20"
state_root = "state"

[[lanes]]
name = "coder"
slots = 1

[[routes]]
kind = "gate.passed"
lane = "coder"

[[routes]]
kind = "gate.failed"
lane = "coder"
"#;

#[test]
fn f_metrics_counts_emitted_events() {
    let (_dir, cfg) = common::factory(CONFIG);
    emit(&cfg, "gate.passed");
    emit(&cfg, "gate.passed");
    emit(&cfg, "gate.failed");

    let m = json(&run(&cfg, &["metrics"]));
    assert_eq!(m["events"], 3);
    assert_eq!(m["rejected"], 0);
    assert_eq!(m["kinds"]["gate.passed"], 2);
    assert_eq!(m["kinds"]["gate.failed"], 1);
    assert_eq!(m["gate"]["passed"], 2);
    assert_eq!(m["gate"]["failed"], 1);

    // After the drain the same events sit in processed/: the gate counts
    // are unchanged (the drain's own job.* events are extra kinds).
    run(&cfg, &["drain"]);
    let m = json(&run(&cfg, &["metrics"]));
    assert_eq!(m["rejected"], 0);
    assert_eq!(m["kinds"]["gate.passed"], 2);
    assert_eq!(m["kinds"]["gate.failed"], 1);
    assert_eq!(m["gate"]["passed"], 2);
    assert_eq!(m["gate"]["failed"], 1);
}

#[test]
fn f_log_tails_the_last_events() {
    let (_dir, cfg) = common::factory(CONFIG);
    emit(&cfg, "gate.passed");
    emit(&cfg, "gate.failed");
    emit(&cfg, "spec.saved");

    let out = run(&cfg, &["log", "--last", "2"]);
    let lines: Vec<serde_json::Value> = out.lines().filter(|l| !l.is_empty()).map(json).collect();
    assert_eq!(lines.len(), 2, "stdout: {out}");
    assert_eq!(lines[0]["kind"], "gate.failed");
    assert_eq!(lines[1]["kind"], "spec.saved");

    let out = run(&cfg, &["log", "--kind", "gate.*"]);
    let lines: Vec<serde_json::Value> = out.lines().filter(|l| !l.is_empty()).map(json).collect();
    assert_eq!(lines.len(), 2, "stdout: {out}");
    for l in &lines {
        assert!(l["kind"].as_str().unwrap().starts_with("gate."));
    }

    // A non-number --since-ms is a usage error.
    let out = run_raw(&cfg, &["metrics", "--since-ms", "x"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("usage: fabricated"), "stderr: {stderr}");
}
