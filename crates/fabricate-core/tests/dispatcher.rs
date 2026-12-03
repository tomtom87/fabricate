use fabricate_core::config::Config;
use fabricate_core::dispatcher::{Dispatcher, Outcome};
use fabricate_core::event::Event;
use serde_json::json;

fn setup() -> (tempfile::TempDir, Dispatcher) {
    let dir = tempfile::tempdir().unwrap();
    let toml = format!(
        r#"
[factory]
name = "t"
state_root = "{}"

[[lanes]]
name = "coder"
slots = 1

[[routes]]
kind = "spec.saved"
lane = "coder"
"#,
        dir.path().display()
    );
    let cfg = Config::from_toml_str(&toml).unwrap();
    let d = Dispatcher::open(&cfg).unwrap();
    (dir, d)
}

#[test]
fn routed_event_becomes_a_job_and_is_archived() {
    let (_d, disp) = setup();
    let ev = Event::new("spec.saved", "t", json!({"spec": "001"})).unwrap();
    let path = disp.inbox().emit(&ev).unwrap();
    let out = disp.handle(&path).unwrap();
    assert_eq!(
        out,
        Outcome::Routed {
            event_id: ev.id.clone(),
            lane: "coder".into(),
            new_job: true
        }
    );
    assert!(!path.exists());
    assert!(disp.inbox().processed_dir().join(ev.file_name()).exists());
    assert_eq!(
        disp.lanes().load("coder").unwrap().queued[0].event_id,
        ev.id
    );
}

#[test]
fn unroutable_event_is_rejected_with_reason() {
    let (_d, disp) = setup();
    let ev = Event::new("issue.opened", "t", json!({})).unwrap();
    let path = disp.inbox().emit(&ev).unwrap();
    let out = disp.handle(&path).unwrap();
    assert!(matches!(out, Outcome::Rejected { ref reason, .. } if reason.contains("issue.opened")));
    let rej = disp.inbox().rejected_dir().join(ev.file_name());
    assert!(rej.exists());
    assert!(disp.lanes().load("coder").unwrap().queued.is_empty());
}

#[test]
fn malformed_file_is_rejected_not_fatal() {
    let (_d, disp) = setup();
    let path = disp.inbox().events_dir().join("event-0000-bad.json");
    std::fs::write(&path, "{nope").unwrap();
    let out = disp.handle(&path).unwrap();
    assert!(matches!(out, Outcome::Rejected { .. }));
    assert!(disp
        .inbox()
        .rejected_dir()
        .join("event-0000-bad.json")
        .exists());
}

#[test]
fn replayed_event_does_not_duplicate_the_job() {
    let (_d, disp) = setup();
    let ev = Event::new("spec.saved", "t", json!({})).unwrap();
    let p = disp.inbox().emit(&ev).unwrap();
    disp.handle(&p).unwrap();
    let p = disp.inbox().emit(&ev).unwrap();
    let out = disp.handle(&p).unwrap();
    assert_eq!(
        out,
        Outcome::Routed {
            event_id: ev.id,
            lane: "coder".into(),
            new_job: false
        }
    );
    assert_eq!(disp.lanes().load("coder").unwrap().queued.len(), 1);
}

#[test]
fn drain_handles_every_pending_event_in_order() {
    let (_d, disp) = setup();
    let a = Event::new("spec.saved", "t", json!({})).unwrap();
    let b = Event::new("nobody.cares", "t", json!({})).unwrap();
    let c = Event::new("spec.saved", "t", json!({})).unwrap();
    for e in [&a, &b, &c] {
        disp.inbox().emit(e).unwrap();
    }
    let outs = disp.drain().unwrap();
    assert_eq!(outs.len(), 3);
    assert!(matches!(outs[1], Outcome::Rejected { .. }));
    let ids: Vec<_> = disp
        .lanes()
        .load("coder")
        .unwrap()
        .queued
        .into_iter()
        .map(|j| j.event_id)
        .collect();
    assert_eq!(ids, vec![a.id, c.id]);
    assert!(disp.inbox().pending().unwrap().is_empty());
}

#[test]
fn handle_of_a_vanished_file_is_skipped() {
    let (_d, disp) = setup();
    let path = disp.inbox().events_dir().join("event-gone.json");
    assert_eq!(disp.handle(&path).unwrap(), Outcome::Gone);
}
