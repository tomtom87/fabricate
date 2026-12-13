//! The control channel (docs/PLAN.md M5): one JSON command per line in, one
//! single-line JSON reply out. Commands only emit events into the inbox;
//! dispatcher-owned kinds are refused. Temp dirs only.

use fabricate_core::config::Config;
use fabricate_core::control::handle_line;
use fabricate_core::event::{Event, TICKET_CLOSED, TICKET_OPENED};
use fabricate_core::gate::{GateRecord, GateStatus};
use fabricate_core::inbox::Inbox;
use serde_json::{json, Value};
use std::path::Path;

fn cfg(dir: &Path) -> Config {
    Config::from_toml_str(&format!(
        "[factory]\nname = \"control\"\nstate_root = \"{}\"\n",
        dir.display()
    ))
    .unwrap()
}

fn reply(cfg: &Config, line: &str) -> Value {
    let out = handle_line(cfg, line);
    assert!(!out.is_empty(), "empty reply for {line:?}");
    serde_json::from_str(&out).unwrap()
}

fn pending_tickets(dir: &Path) -> Vec<serde_json::Value> {
    let inbox = Inbox::open(dir).unwrap();
    inbox
        .pending()
        .unwrap()
        .into_iter()
        .map(|p| inbox.read(&p).unwrap())
        .map(|e| json!({ "id": e.id, "kind": e.kind, "source": e.source, "payload": e.payload }))
        .collect()
}

/// Write one gate record for GH-1, the way the gate stage saves it.
fn gate_record(dir: &Path, status: GateStatus) {
    let rec = GateRecord {
        ticket: "GH-1".into(),
        spec_hash: "0".into(),
        failures: 0,
        status,
        refs: json!({}),
        history: vec![],
    };
    let p = dir.join("state").join("gates").join("GH-1.json");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, serde_json::to_vec_pretty(&rec).unwrap()).unwrap();
}

#[test]
fn emit_writes_the_event_and_replies_ok() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = cfg(dir.path());

    let line = json!({
        "cmd": "emit",
        "kind": "spec.saved",
        "payload": { "spec": "001" },
        "source": "control-test"
    })
    .to_string();
    let r = reply(&cfg, &line);
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["kind"], json!("spec.saved"));
    let event_id = r["event_id"].as_str().unwrap();
    assert!(!event_id.is_empty());

    let events = pending_tickets(dir.path());
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["id"], json!(event_id));
    assert_eq!(events[0]["kind"], json!("spec.saved"));
    assert_eq!(events[0]["source"], json!("control-test"));
    assert_eq!(events[0]["payload"], json!({ "spec": "001" }));

    // No source, no payload: the source defaults to `control`, the payload
    // to an empty object.
    let line = json!({ "cmd": "emit", "kind": "ci.run.finished" }).to_string();
    let r = reply(&cfg, &line);
    assert_eq!(r["ok"], json!(true));
    let events = pending_tickets(dir.path());
    assert_eq!(events.len(), 2);
    assert_eq!(events[1]["kind"], json!("ci.run.finished"));
    assert_eq!(events[1]["source"], json!("control"));
    assert_eq!(events[1]["payload"], json!({}));
}

#[test]
fn open_and_close_emit_ticket_events() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = cfg(dir.path());

    let r = reply(
        &cfg,
        &json!({ "cmd": "open", "ticket": "T-1", "base": "main" }).to_string(),
    );
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["kind"], json!(TICKET_OPENED));

    let r = reply(
        &cfg,
        &json!({ "cmd": "close", "ticket": "T-1" }).to_string(),
    );
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["kind"], json!(TICKET_CLOSED));

    let events = pending_tickets(dir.path());
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["kind"], json!(TICKET_OPENED));
    assert_eq!(
        events[0]["payload"],
        json!({ "ticket": "T-1", "base": "main" })
    );
    assert_eq!(events[1]["kind"], json!(TICKET_CLOSED));
    assert_eq!(events[1]["payload"], json!({ "ticket": "T-1" }));
}

#[test]
fn an_invalid_ticket_name_is_an_error_and_emits_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = cfg(dir.path());

    for line in [
        json!({ "cmd": "open", "ticket": "bad ticket!" }).to_string(),
        json!({ "cmd": "open", "ticket": "../escape" }).to_string(),
        json!({ "cmd": "close", "ticket": "trailing." }).to_string(),
    ] {
        let r = reply(&cfg, &line);
        assert_eq!(r["ok"], json!(false), "{line}");
        assert!(!r["error"].as_str().unwrap().is_empty(), "{line}");
    }
    assert!(pending_tickets(dir.path()).is_empty());
}

#[test]
fn dispatcher_owned_kinds_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = cfg(dir.path());

    for kind in [
        "job.queued",
        "job.claimed",
        "job.finished",
        "ticket.worktree.ready",
        "ticket.worktree.removed",
    ] {
        let line = json!({ "cmd": "emit", "kind": kind }).to_string();
        let r = reply(&cfg, &line);
        assert_eq!(r["ok"], json!(false), "{kind}");
        assert!(
            r["error"].as_str().unwrap().contains("dispatcher-owned"),
            "{kind}: {}",
            r["error"]
        );
    }
    assert!(pending_tickets(dir.path()).is_empty());
}

#[test]
fn metrics_command_replies_with_metrics_and_emits_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = cfg(dir.path());
    let inbox = Inbox::open(dir.path()).unwrap();
    inbox
        .emit(&Event::new("gate.passed", "t", json!({})).unwrap())
        .unwrap();

    let r = reply(&cfg, r#"{"cmd":"metrics"}"#);
    assert_eq!(r["ok"], true);
    let m = &r["metrics"];
    assert_eq!(m["events"], 1);
    assert_eq!(m["rejected"], 0);
    assert_eq!(m["kinds"]["gate.passed"], 1);
    assert_eq!(m["gate"]["passed"], 1);
    assert!(m["first_ms"].is_u64());
    assert!(m["last_ms"].is_u64());

    // since_ms past the last event counts nothing.
    let r = reply(
        &cfg,
        &format!(
            r#"{{"cmd":"metrics","since_ms":{}}}"#,
            m["last_ms"].as_u64().unwrap() + 1
        ),
    );
    assert_eq!(r["ok"], true);
    assert_eq!(r["metrics"]["events"], 0);
    assert!(r["metrics"]["first_ms"].is_null());
    assert!(r["metrics"]["last_ms"].is_null());

    // Read-only: the pending set is exactly the one event emitted above.
    let events = pending_tickets(dir.path());
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["kind"], "gate.passed");
}

#[test]
fn bad_json_unknown_cmd_and_missing_fields_are_errors_not_panics() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = cfg(dir.path());

    for line in [
        "{not json",
        "",
        "{}",
        r#"{"cmd":"teleport"}"#,
        r#"{"cmd":"emit"}"#,
        r#"{"cmd":"emit","kind":"spec.saved","payload":null,"source":5}"#,
        r#"{"cmd":"open"}"#,
        r#"{"cmd":"close"}"#,
        r#"{"cmd":"emit","kind":"Bad Kind"}"#,
    ] {
        let r = reply(&cfg, line);
        assert_eq!(r["ok"], json!(false), "{line:?}");
        assert!(r["error"].is_string(), "{line:?}");
    }
    assert!(pending_tickets(dir.path()).is_empty());
}

#[test]
fn resolve_without_a_gate_record_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = cfg(dir.path());

    let r = reply(
        &cfg,
        r#"{"cmd":"resolve","ticket":"GH-1","decision":"pass"}"#,
    );
    assert_eq!(r["ok"], json!(false));
    assert!(
        r["error"].as_str().unwrap().contains("never been gated"),
        "{}",
        r["error"]
    );
    assert!(pending_tickets(dir.path()).is_empty());
}

#[test]
fn resolve_refuses_a_gate_that_is_not_held() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = cfg(dir.path());
    gate_record(dir.path(), GateStatus::Passed);

    let r = reply(
        &cfg,
        r#"{"cmd":"resolve","ticket":"GH-1","decision":"pass"}"#,
    );
    assert_eq!(r["ok"], json!(false));
    assert!(
        r["error"].as_str().unwrap().contains("not held"),
        "{}",
        r["error"]
    );
    assert!(pending_tickets(dir.path()).is_empty());
}

#[test]
fn resolve_and_decide_refuse_unknown_decisions() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = cfg(dir.path());
    gate_record(dir.path(), GateStatus::Held);

    let r = reply(
        &cfg,
        r#"{"cmd":"resolve","ticket":"GH-1","decision":"maybe"}"#,
    );
    assert_eq!(r["ok"], json!(false));
    assert!(
        r["error"].as_str().unwrap().contains("unknown decision"),
        "{}",
        r["error"]
    );

    let r = reply(
        &cfg,
        r#"{"cmd":"decide","ticket":"GH-1","decision":"maybe"}"#,
    );
    assert_eq!(r["ok"], json!(false));
    assert!(
        r["error"].as_str().unwrap().contains("unknown decision"),
        "{}",
        r["error"]
    );
    assert!(pending_tickets(dir.path()).is_empty());
}

#[test]
fn resolve_releases_a_held_gate() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = cfg(dir.path());
    gate_record(dir.path(), GateStatus::Held);

    let r = reply(
        &cfg,
        r#"{"cmd":"resolve","ticket":"GH-1","decision":"pass"}"#,
    );
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["kind"], json!("gate.resolve"));

    // The event landed in the inbox with the control channel's by.
    let events = pending_tickets(dir.path());
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["kind"], json!("gate.resolve"));
    assert_eq!(
        events[0]["payload"],
        json!({ "ticket": "GH-1", "decision": "pass", "reason": "", "by": "control" })
    );
}
