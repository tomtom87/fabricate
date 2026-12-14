//! Flow scenario S28: a running daemon applies config changes in place.
//! `config set` edits `fabricate.toml` and audits a `config.changed` event;
//! the daemon's watcher picks the event up and reloads. Hot keys are
//! applied at once; restart-only keys keep their running value and are
//! reported in `pending_restart`; an invalid file is refused and the
//! daemon keeps serving; a valid file reloads again.

mod common;

use common::*;
use serde_json::{json, Value};

const CONFIG: &str = r#"
[factory]
name = "flow-config-reload"
state_root = "state"

[webhook]
secret = "hook"

[secrets.hook]
env = "SUPERSECRET_ENV_MARKER"

[[lanes]]
name = "coder"
slots = 1

[[routes]]
kind = "spec.saved"
lane = "coder"
"#;

fn rig() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(&cfg, CONFIG).unwrap();
    (dir, cfg)
}

/// The next daemon line matching `pred`, blocking on its stdout.
fn wait(r: &Running, pred: &dyn Fn(&Value) -> bool) -> Value {
    loop {
        let line = r.next_line();
        if pred(&line) {
            return line;
        }
    }
}

/// Write an event file straight into the inbox's `events/` directory, the
/// file `fabricated emit` would write — for when the config file is broken
/// and the CLI cannot load it just to emit.
fn emit_direct(events_dir: &std::path::Path, kind: &str) -> String {
    let id = format!(
        "{:013}-{:08x}-direct",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
        std::process::id()
    );
    let event = json!({
        "id": id,
        "kind": kind,
        "source": "test",
        "payload": {},
        "emitted_at_ms": 0,
    });
    let name = format!("event-{id}.json");
    let tmp = events_dir.join(format!("{name}.tmp"));
    std::fs::write(&tmp, event.to_string()).unwrap();
    std::fs::rename(&tmp, events_dir.join(&name)).unwrap();
    id
}

#[test]
fn config_changes_reload_the_running_daemon() {
    let (dir, cfg) = rig();
    let r = Running::start(&cfg);
    let events_dir = dir.path().join("state/inbox/events");

    wait(&r, &|l| l["status"] == "ready");

    // (1) A hot key: applied in place, nothing waits for a restart.
    let set = json(&run(&cfg, &["config", "set", "ci.max_failures", "5"]));
    assert_eq!(set["restart_required"], false);
    let reloaded = wait(&r, &|l| l["status"] == "reloaded");
    assert_eq!(reloaded["pending_restart"], json!([]));

    // (2) A restart-only key: the file changes, the running value waits.
    let set = json(&run(
        &cfg,
        &["config", "set", "webhook.listen", r#""127.0.0.1:0""#],
    ));
    assert_eq!(set["restart_required"], true);
    let reloaded = wait(&r, &|l| l["status"] == "reloaded");
    let pending = reloaded["pending_restart"].as_array().unwrap();
    assert!(
        pending.iter().any(|k| k == "webhook.listen"),
        "pending_restart lists the restart-only key: {reloaded}"
    );

    // (3) An invalid file: the reload is refused, the daemon keeps serving.
    std::fs::write(&cfg, "not [toml").unwrap();
    emit_direct(&events_dir, "config.changed");
    wait(&r, &|l| l["status"] == "reload_failed");
    // Still alive: a normal event is still routed, like in flow_event_routed.
    let id = emit_direct(&events_dir, "spec.saved");
    let routed = wait(&r, &|l| l["outcome"] == "routed");
    assert_eq!(routed["event_id"], id);

    // (4) A valid file again: the next reload succeeds.
    std::fs::write(&cfg, CONFIG).unwrap();
    run(&cfg, &["emit", "config.changed"]);
    wait(&r, &|l| l["status"] == "reloaded");

    // The Drop guard kills the daemon.
    drop(r);
}
