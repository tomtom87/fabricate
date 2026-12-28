//! The control channel (docs/PLAN.md M5): one JSON command per line in, one
//! single-line JSON reply out. Commands only emit events into the inbox;
//! dispatcher-owned kinds are refused. Temp dirs only.

use fabricate_core::config::Config;
use fabricate_core::control::{handle_line, handle_line_all_projects};
use fabricate_core::event::{Event, TICKET_CLOSED, TICKET_OPENED};
use fabricate_core::gate::{GateRecord, GateStatus};
use fabricate_core::inbox::Inbox;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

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

// ---- the multiplexed channel (control-all-projects-routing) ----

/// Restores `FABRICATE_PROJECTS` when dropped; holding the lock for the
/// guard's life keeps the registry tests from interleaving.
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct EnvGuard {
    saved: Option<std::ffi::OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl EnvGuard {
    /// Set `FABRICATE_PROJECTS` to `value` for the guard's life.
    fn registry(value: &Path) -> Self {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved = std::env::var_os("FABRICATE_PROJECTS");
        std::env::set_var("FABRICATE_PROJECTS", value);
        Self { saved, _lock }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match self.saved.take() {
            Some(v) => std::env::set_var("FABRICATE_PROJECTS", v),
            None => std::env::remove_var("FABRICATE_PROJECTS"),
        }
    }
}

/// A project config at `dir/<name>/fabricate.toml` with factory name
/// `proj-<name>` and state_root `state` (relative to the config file).
fn project_config(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name).join("fabricate.toml");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(
        &p,
        format!("[factory]\nname = \"proj-{name}\"\nstate_root = \"state\"\n"),
    )
    .unwrap();
    p
}

/// A registry at `dir/projects.toml` listing the given (name, config)
/// entries, in order.
fn write_registry(dir: &Path, entries: &[(&str, &Path)]) -> PathBuf {
    let mut text = String::new();
    for (name, config) in entries {
        text.push_str(&format!(
            "[[projects]]\nname = \"{name}\"\nconfig = \"{}\"\n\n",
            config.display()
        ));
    }
    let registry = dir.join("projects.toml");
    std::fs::write(&registry, text).unwrap();
    registry
}

/// The pending events of project `name`'s inbox (`dir/<name>/state`).
fn project_pending(dir: &Path, name: &str) -> Vec<Value> {
    let inbox = Inbox::open(&dir.join(name).join("state")).unwrap();
    inbox
        .pending()
        .unwrap()
        .into_iter()
        .map(|p| inbox.read(&p).unwrap())
        .map(|e| json!({ "id": e.id, "kind": e.kind }))
        .collect()
}

/// One multiplexed line in, the parsed reply out.
fn all_reply(line: &str) -> Value {
    let out = handle_line_all_projects(line);
    assert!(!out.is_empty(), "empty reply for {line:?}");
    serde_json::from_str(&out).expect("the reply is one JSON line")
}

#[test]
fn handle_line_all_projects_routes_by_project_field() {
    let dir = tempfile::tempdir().unwrap();
    let alpha = project_config(dir.path(), "alpha");
    let beta = project_config(dir.path(), "beta");
    let registry = write_registry(dir.path(), &[("alpha", &alpha), ("beta", &beta)]);
    let _env = EnvGuard::registry(&registry);

    // A given project field routes the command to that project.
    let r = all_reply(r#"{"cmd":"emit","kind":"spec.saved","project":"alpha"}"#);
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["kind"], json!("spec.saved"));
    let a_id = r["event_id"].as_str().unwrap().to_owned();

    let r = all_reply(r#"{"cmd":"emit","kind":"spec.saved","project":"beta"}"#);
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["kind"], json!("spec.saved"));
    let b_id = r["event_id"].as_str().unwrap().to_owned();

    // Per-project isolation: each event is in its own project's inbox.
    let a = project_pending(dir.path(), "alpha");
    let b = project_pending(dir.path(), "beta");
    assert_eq!(a.len(), 1);
    assert_eq!(a[0]["id"], json!(a_id));
    assert_eq!(b.len(), 1);
    assert_eq!(b[0]["id"], json!(b_id));

    // Omitted project with several registered: an error listing them,
    // and nothing is emitted.
    let r = all_reply(r#"{"cmd":"emit","kind":"spec.saved"}"#);
    assert_eq!(r["ok"], json!(false));
    let err = r["error"].as_str().unwrap();
    assert!(err.contains("alpha"), "{err}");
    assert!(err.contains("beta"), "{err}");
    assert_eq!(project_pending(dir.path(), "alpha").len(), 1);
    assert_eq!(project_pending(dir.path(), "beta").len(), 1);

    // An unknown project: an error naming it.
    let r = all_reply(r#"{"cmd":"emit","kind":"spec.saved","project":"nope"}"#);
    assert_eq!(r["ok"], json!(false));
    assert!(r["error"].as_str().unwrap().contains("nope"));

    // A non-string project field: an error.
    let r = all_reply(r#"{"cmd":"emit","kind":"spec.saved","project":5}"#);
    assert_eq!(r["ok"], json!(false));
    assert!(r["error"].as_str().unwrap().contains("`project`"));

    // A malformed line keeps the bad command reply.
    let r = all_reply("{not json");
    assert_eq!(r["ok"], json!(false));
    assert!(r["error"].as_str().unwrap().contains("bad command"));

    // Omitted project with exactly one registered: the sole project.
    write_registry(dir.path(), &[("alpha", &alpha)]);
    let r = all_reply(r#"{"cmd":"emit","kind":"ci.run.finished"}"#);
    assert_eq!(r["ok"], json!(true));
    let c_id = r["event_id"].as_str().unwrap().to_owned();
    let a = project_pending(dir.path(), "alpha");
    assert_eq!(a.len(), 2);
    assert_eq!(a[1]["id"], json!(c_id));
    assert_eq!(project_pending(dir.path(), "beta").len(), 1);

    // No projects registered: an error naming the registry path.
    write_registry(dir.path(), &[]);
    let r = all_reply(r#"{"cmd":"emit","kind":"spec.saved"}"#);
    assert_eq!(r["ok"], json!(false));
    assert!(r["error"]
        .as_str()
        .unwrap()
        .contains(registry.to_str().unwrap()));
}

#[test]
fn handle_line_all_projects_star_fans_out_to_every_project() {
    let dir = tempfile::tempdir().unwrap();
    let alpha = project_config(dir.path(), "alpha");
    let beta = project_config(dir.path(), "beta");
    let registry = write_registry(dir.path(), &[("alpha", &alpha), ("beta", &beta)]);
    let _env = EnvGuard::registry(&registry);

    // "*" applies the command to every registered project and replies one
    // line with each project's own reply.
    let r = all_reply(r#"{"cmd":"emit","kind":"spec.saved","project":"*"}"#);
    assert_eq!(r["ok"], json!(true));
    let projects = &r["projects"];
    assert_eq!(projects.as_object().unwrap().len(), 2);
    assert_eq!(projects["alpha"]["ok"], json!(true));
    assert_eq!(projects["beta"]["ok"], json!(true));
    let a_id = projects["alpha"]["event_id"].as_str().unwrap().to_owned();
    let b_id = projects["beta"]["event_id"].as_str().unwrap().to_owned();

    // Each event landed only in its own project's inbox.
    let a = project_pending(dir.path(), "alpha");
    let b = project_pending(dir.path(), "beta");
    assert_eq!(a.len(), 1);
    assert_eq!(a[0]["id"], json!(a_id));
    assert_eq!(b.len(), 1);
    assert_eq!(b[0]["id"], json!(b_id));

    // A project whose config does not load gets an error reply of its
    // own; the aggregate ok is false and the healthy project still got
    // its event.
    let ghost = dir.path().join("ghost/fabricate.toml");
    write_registry(dir.path(), &[("alpha", &alpha), ("ghost", &ghost)]);
    let r = all_reply(r#"{"cmd":"emit","kind":"spec.saved","project":"*"}"#);
    assert_eq!(r["ok"], json!(false));
    assert_eq!(r["projects"]["alpha"]["ok"], json!(true));
    assert_eq!(r["projects"]["ghost"]["ok"], json!(false));
    assert!(r["projects"]["ghost"]["error"].as_str().is_some());
    assert_eq!(project_pending(dir.path(), "alpha").len(), 2);
}
