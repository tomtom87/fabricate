use fabricate_core::config::LaneConfig;
use fabricate_core::lanes::{LaneError, LaneReader, LaneStore};
use fabricate_core::lock::{LockError, WriterLock};

#[test]
fn acquire_records_the_holder_pid() {
    let dir = tempfile::tempdir().unwrap();
    let _lock = WriterLock::acquire(dir.path()).unwrap();
    let text = std::fs::read_to_string(dir.path().join("state/writer.lock")).unwrap();
    assert_eq!(text.trim(), std::process::id().to_string());
}

#[test]
fn a_second_writer_is_refused_and_told_who_holds_it() {
    let dir = tempfile::tempdir().unwrap();
    let _lock = WriterLock::acquire(dir.path()).unwrap();
    match WriterLock::acquire(dir.path()) {
        Err(LockError::Held { holder, path }) => {
            assert_eq!(holder, Some(std::process::id()));
            assert!(path.ends_with("state/writer.lock"));
        }
        other => panic!("expected Held, got {other:?}"),
    }
}

#[test]
fn the_lock_is_released_when_dropped() {
    let dir = tempfile::tempdir().unwrap();
    drop(WriterLock::acquire(dir.path()).unwrap());
    WriterLock::acquire(dir.path()).expect("free again");
}

#[test]
fn different_state_roots_do_not_contend() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let _la = WriterLock::acquire(a.path()).unwrap();
    let _lb = WriterLock::acquire(b.path()).unwrap();
}

fn lanes() -> Vec<LaneConfig> {
    vec![LaneConfig {
        name: "coder".into(),
        slots: 1,
        stage: None,
    }]
}

#[test]
fn only_one_lane_store_may_write_a_state_root() {
    let dir = tempfile::tempdir().unwrap();
    let first = LaneStore::open(dir.path(), &lanes()).unwrap();
    assert!(matches!(
        LaneStore::open(dir.path(), &lanes()),
        Err(LaneError::Lock(LockError::Held { .. }))
    ));
    drop(first);
    LaneStore::open(dir.path(), &lanes()).expect("writer slot is free after drop");
}

#[test]
fn a_cloned_store_keeps_the_lock_until_the_last_clone_drops() {
    let dir = tempfile::tempdir().unwrap();
    let a = LaneStore::open(dir.path(), &lanes()).unwrap();
    let b = a.clone();
    drop(a);
    assert!(
        LaneStore::open(dir.path(), &lanes()).is_err(),
        "clone still holds it"
    );
    drop(b);
    assert!(LaneStore::open(dir.path(), &lanes()).is_ok());
}

#[test]
fn readers_work_alongside_the_writer() {
    let dir = tempfile::tempdir().unwrap();
    let writer = LaneStore::open(dir.path(), &lanes()).unwrap();
    let ev = fabricate_core::event::Event::new("spec.saved", "t", serde_json::json!({})).unwrap();
    writer.enqueue("coder", &ev).unwrap();
    let reader = LaneReader::new(dir.path(), &lanes());
    assert_eq!(reader.load("coder").unwrap().queued.len(), 1);
    assert_eq!(reader.snapshot().unwrap().len(), 1);
}

#[test]
fn a_reader_never_writes_and_shows_empty_lanes_for_a_fresh_root() {
    let dir = tempfile::tempdir().unwrap();
    let reader = LaneReader::new(dir.path(), &lanes());
    let st = reader.load("coder").unwrap();
    assert_eq!((st.slots, st.queued.len(), st.running.len()), (1, 0, 0));
    assert!(
        !dir.path().join("state").exists(),
        "a read must not create state"
    );
    assert!(matches!(
        reader.load("nope"),
        Err(LaneError::UnknownLane(_))
    ));
}
