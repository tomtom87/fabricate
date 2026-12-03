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
            stage: None,
        },
        LaneConfig {
            name: "ci".into(),
            slots: 2,
            stage: None,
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
    drop(s); // one writer at a time (see tests/lock.rs)
    let lanes = vec![LaneConfig {
        name: "coder".into(),
        slots: 1,
        stage: None,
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

// ---- claiming and finishing (slots) ----

use fabricate_core::lanes::FinishStatus;

fn enqueue_n(s: &LaneStore, lane: &str, n: usize) -> Vec<String> {
    (0..n)
        .map(|_| {
            let ev = Event::new("spec.saved", "t", json!({})).unwrap();
            s.enqueue(lane, &ev).unwrap();
            ev.id
        })
        .collect()
}

#[test]
fn claim_moves_the_oldest_queued_job_to_slot_zero() {
    let (_d, s) = store();
    let ids = enqueue_n(&s, "coder", 2);
    let run = s.claim_next("coder").unwrap().expect("claimed");
    assert_eq!(run.job.event_id, ids[0]);
    assert_eq!(run.slot, 0);
    let st = s.load("coder").unwrap();
    assert_eq!(st.running, vec![run]);
    assert_eq!(st.queued.len(), 1);
    assert_eq!(st.queued[0].event_id, ids[1]);
}

#[test]
fn claim_on_an_empty_queue_is_none() {
    let (_d, s) = store();
    assert!(s.claim_next("coder").unwrap().is_none());
}

#[test]
fn claim_stops_when_every_slot_is_taken() {
    let (_d, s) = store();
    enqueue_n(&s, "coder", 2); // 1 slot
    assert!(s.claim_next("coder").unwrap().is_some());
    assert!(s.claim_next("coder").unwrap().is_none(), "no free slot");
    enqueue_n(&s, "ci", 3); // 2 slots
    let a = s.claim_next("ci").unwrap().unwrap();
    let b = s.claim_next("ci").unwrap().unwrap();
    assert_eq!((a.slot, b.slot), (0, 1));
    assert!(s.claim_next("ci").unwrap().is_none());
}

#[test]
fn finish_frees_the_slot_and_records_the_result() {
    let (dir, s) = store();
    let ids = enqueue_n(&s, "coder", 2);
    s.claim_next("coder").unwrap();
    let fin = s.finish("coder", &ids[0], FinishStatus::Ok).unwrap();
    assert_eq!(fin.job.event_id, ids[0]);
    assert_eq!(fin.status, FinishStatus::Ok);
    assert!(s.load("coder").unwrap().running.is_empty());
    let rec = dir
        .path()
        .join(format!("state/finished/coder/{}.json", ids[0]));
    assert!(rec.is_file(), "finished record missing");
    // The freed slot is reused for the next job.
    let next = s.claim_next("coder").unwrap().unwrap();
    assert_eq!(
        (next.job.event_id.as_str(), next.slot),
        (ids[1].as_str(), 0)
    );
}

#[test]
fn a_failed_finish_is_recorded_as_failed() {
    let (dir, s) = store();
    let ids = enqueue_n(&s, "coder", 1);
    s.claim_next("coder").unwrap();
    let fin = s.finish("coder", &ids[0], FinishStatus::Failed).unwrap();
    assert_eq!(fin.status, FinishStatus::Failed);
    let text = std::fs::read_to_string(
        dir.path()
            .join(format!("state/finished/coder/{}.json", ids[0])),
    )
    .unwrap();
    assert!(text.contains("\"failed\""));
}

#[test]
fn finishing_a_job_that_is_not_running_is_an_error() {
    let (_d, s) = store();
    let ids = enqueue_n(&s, "coder", 1); // queued, never claimed
    assert!(matches!(
        s.finish("coder", &ids[0], FinishStatus::Ok),
        Err(LaneError::NotRunning { .. })
    ));
    assert!(matches!(
        s.finish("coder", "nope", FinishStatus::Ok),
        Err(LaneError::NotRunning { .. })
    ));
}

#[test]
fn running_jobs_survive_reopen_and_slots_follow_config() {
    let (dir, s) = store();
    enqueue_n(&s, "ci", 3);
    s.claim_next("ci").unwrap();
    s.claim_next("ci").unwrap();
    drop(s);
    // Config shrinks ci to one slot: running jobs are kept, nothing new is claimed.
    let lanes = vec![LaneConfig {
        name: "ci".into(),
        slots: 1,
        stage: None,
    }];
    let s2 = LaneStore::open(dir.path(), &lanes).unwrap();
    assert_eq!(s2.load("ci").unwrap().running.len(), 2);
    assert!(s2.claim_next("ci").unwrap().is_none());
}

#[test]
fn state_files_from_before_slots_still_load() {
    let (dir, s) = store();
    drop(s);
    let p = dir.path().join("state/lanes/coder.json");
    std::fs::write(&p, r#"{"lane":"coder","slots":1,"queued":[]}"#).unwrap();
    let lanes = vec![LaneConfig {
        name: "coder".into(),
        slots: 1,
        stage: None,
    }];
    let s = LaneStore::open(dir.path(), &lanes).unwrap();
    assert!(s.load("coder").unwrap().running.is_empty());
}

#[test]
fn open_does_not_rewrite_lane_files_that_need_no_change() {
    // `fabricated state` opens the store while the daemon may be writing it.
    // A read-only open must not race the daemon with a rewrite.
    let (dir, s) = store();
    enqueue_n(&s, "coder", 1);
    drop(s);
    let p = dir.path().join("state/lanes/coder.json");
    let marker = r#"{"lane":"coder","slots":1,"queued":[],"running":[]}"#; // compact on purpose
    std::fs::write(&p, marker).unwrap();
    let lanes = vec![
        LaneConfig {
            name: "coder".into(),
            slots: 1,
            stage: None,
        },
        LaneConfig {
            name: "ci".into(),
            slots: 2,
            stage: None,
        },
    ];
    LaneStore::open(dir.path(), &lanes).unwrap();
    assert_eq!(std::fs::read_to_string(&p).unwrap(), marker);
}
