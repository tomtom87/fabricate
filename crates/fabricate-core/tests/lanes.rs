use fabricate_core::config::LaneConfig;
use fabricate_core::event::Event;
use fabricate_core::lanes::{LaneError, LaneStore};
use serde_json::json;

fn store() -> (tempfile::TempDir, LaneStore) {
    let dir = tempfile::tempdir().unwrap();
    let lanes = vec![
        LaneConfig {
            name: "coder".into(),
            slots: 1,
        },
        LaneConfig {
            name: "ci".into(),
            slots: 2,
        },
    ];
    let s = LaneStore::open(dir.path(), &lanes).unwrap();
    (dir, s)
}

#[test]
fn open_creates_an_empty_state_file_per_lane() {
    let (dir, s) = store();
    for lane in ["coder", "ci"] {
        assert!(dir
            .path()
            .join("state/lanes")
            .join(format!("{lane}.json"))
            .is_file());
        let st = s.load(lane).unwrap();
        assert_eq!(st.lane, lane);
        assert!(st.queued.is_empty());
    }
    assert_eq!(s.load("ci").unwrap().slots, 2);
}

#[test]
fn enqueue_appends_a_job_for_the_event() {
    let (_d, s) = store();
    let ev = Event::new("spec.saved", "t", json!({"spec": "001"})).unwrap();
    let job = s.enqueue("coder", &ev).unwrap().expect("new job");
    assert_eq!(job.event_id, ev.id);
    assert_eq!(job.kind, "spec.saved");
    let st = s.load("coder").unwrap();
    assert_eq!(st.queued, vec![job]);
}

#[test]
fn enqueue_is_idempotent_per_event() {
    let (_d, s) = store();
    let ev = Event::new("spec.saved", "t", json!({})).unwrap();
    assert!(s.enqueue("coder", &ev).unwrap().is_some());
    assert!(
        s.enqueue("coder", &ev).unwrap().is_none(),
        "second enqueue must be a no-op"
    );
    assert_eq!(s.load("coder").unwrap().queued.len(), 1);
}

#[test]
fn jobs_keep_emit_order() {
    let (_d, s) = store();
    let a = Event::new("spec.saved", "t", json!({})).unwrap();
    let b = Event::new("spec.saved", "t", json!({})).unwrap();
    s.enqueue("coder", &a).unwrap();
    s.enqueue("coder", &b).unwrap();
    let ids: Vec<_> = s
        .load("coder")
        .unwrap()
        .queued
        .into_iter()
        .map(|j| j.event_id)
        .collect();
    assert_eq!(ids, vec![a.id, b.id]);
}

#[test]
fn unknown_lane_is_an_error() {
    let (_d, s) = store();
    let ev = Event::new("spec.saved", "t", json!({})).unwrap();
    assert!(matches!(s.enqueue("nope", &ev), Err(LaneError::UnknownLane(l)) if l == "nope"));
}

#[test]
fn reopen_keeps_existing_state() {
    let (dir, s) = store();
    let ev = Event::new("spec.saved", "t", json!({})).unwrap();
    s.enqueue("coder", &ev).unwrap();
    let lanes = vec![LaneConfig {
        name: "coder".into(),
        slots: 1,
    }];
    let s2 = LaneStore::open(dir.path(), &lanes).unwrap();
    assert_eq!(s2.load("coder").unwrap().queued.len(), 1);
}

#[test]
fn snapshot_lists_all_lanes_in_config_order() {
    let (_d, s) = store();
    let names: Vec<_> = s.snapshot().unwrap().into_iter().map(|l| l.lane).collect();
    assert_eq!(names, vec!["coder", "ci"]);
}
