use fabricate_core::event::{Event, EventError};
use fabricate_core::inbox::{Inbox, InboxError};
use serde_json::json;

fn inbox() -> (tempfile::TempDir, Inbox) {
    let dir = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(dir.path()).unwrap();
    (dir, inbox)
}

#[test]
fn open_creates_the_contract_dirs() {
    let (dir, _inbox) = inbox();
    for sub in [
        "inbox/events",
        "inbox/processed",
        "inbox/rejected",
        "inbox/tmp",
    ] {
        assert!(dir.path().join(sub).is_dir(), "{sub} missing");
    }
}

#[test]
fn event_kind_must_be_dotted_lowercase() {
    assert!(Event::new("spec.saved", "test", json!({})).is_ok());
    assert!(Event::new("ci.run.finished", "test", json!({})).is_ok());
    for bad in [
        "",
        "Spec.Saved",
        "spec..saved",
        ".spec",
        "spec.",
        "spec saved",
    ] {
        assert!(
            matches!(
                Event::new(bad, "test", json!({})),
                Err(EventError::BadKind(_))
            ),
            "{bad:?} should be rejected"
        );
    }
}

#[test]
fn event_ids_are_unique_and_sort_in_emit_order() {
    let a = Event::new("spec.saved", "t", json!({})).unwrap();
    let b = Event::new("spec.saved", "t", json!({})).unwrap();
    assert_ne!(a.id, b.id);
    assert!(a.id < b.id, "{} !< {}", a.id, b.id);
}

#[test]
fn emit_then_pending_round_trips() {
    let (_d, inbox) = inbox();
    let ev = Event::new("spec.saved", "test", json!({"spec": "001"})).unwrap();
    let path = inbox.emit(&ev).unwrap();
    assert!(path.starts_with(inbox.events_dir()));
    let pending = inbox.pending().unwrap();
    assert_eq!(pending, vec![path.clone()]);
    assert_eq!(inbox.read(&path).unwrap(), ev);
    assert_eq!(
        std::fs::read_dir(inbox.tmp_dir()).unwrap().count(),
        0,
        "tmp left behind"
    );
}

#[test]
fn pending_is_in_emit_order_and_ignores_other_files() {
    let (_d, inbox) = inbox();
    let ids: Vec<_> = (0..3)
        .map(|i| {
            let ev = Event::new("spec.saved", "t", json!({ "i": i })).unwrap();
            inbox.emit(&ev).unwrap();
            ev.id
        })
        .collect();
    std::fs::write(inbox.events_dir().join("notes.txt"), "x").unwrap();
    std::fs::write(inbox.events_dir().join(".event-partial.json"), "x").unwrap();
    let got: Vec<_> = inbox
        .pending()
        .unwrap()
        .iter()
        .map(|p| inbox.read(p).unwrap().id)
        .collect();
    assert_eq!(got, ids);
}

#[test]
fn history_is_sorted_across_events_and_processed() {
    let (_d, inbox) = inbox();
    let ids: Vec<_> = (0..3)
        .map(|i| {
            let ev = Event::new("spec.saved", "t", json!({ "i": i })).unwrap();
            inbox.emit(&ev).unwrap();
            ev.id
        })
        .collect();
    // Archive the first and the last: history must still come back in
    // emit order, regardless of which directory holds each file.
    let p0 = inbox.events_dir().join(format!("event-{}.json", ids[0]));
    let p2 = inbox.events_dir().join(format!("event-{}.json", ids[2]));
    inbox.mark_processed(&p0).unwrap();
    inbox.mark_processed(&p2).unwrap();

    let got: Vec<_> = inbox
        .history()
        .unwrap()
        .iter()
        .map(|e| e.id.clone())
        .collect();
    assert_eq!(got, ids);
}

#[test]
fn mark_processed_moves_the_file() {
    let (_d, inbox) = inbox();
    let ev = Event::new("spec.saved", "t", json!({})).unwrap();
    let p = inbox.emit(&ev).unwrap();
    let done = inbox.mark_processed(&p).unwrap();
    assert!(!p.exists());
    assert!(done.starts_with(inbox.processed_dir()));
    assert!(inbox.pending().unwrap().is_empty());
}

#[test]
fn mark_rejected_moves_the_file_and_records_reason() {
    let (_d, inbox) = inbox();
    let ev = Event::new("spec.saved", "t", json!({})).unwrap();
    let p = inbox.emit(&ev).unwrap();
    let rej = inbox.mark_rejected(&p, "no route").unwrap();
    assert!(!p.exists());
    assert!(rej.starts_with(inbox.rejected_dir()));
    let reason = std::fs::read_to_string(rej.with_extension("reason.txt")).unwrap();
    assert_eq!(reason.trim(), "no route");
}

#[test]
fn malformed_event_file_is_a_read_error() {
    let (_d, inbox) = inbox();
    let p = inbox.events_dir().join("event-0000-bad.json");
    std::fs::write(&p, "{not json").unwrap();
    assert!(matches!(inbox.read(&p), Err(InboxError::Malformed { .. })));
}

#[test]
fn read_rejects_bad_kind_inside_file() {
    let (_d, inbox) = inbox();
    let p = inbox.events_dir().join("event-0000-badkind.json");
    std::fs::write(
        &p,
        r#"{"id":"0000-badkind","kind":"Not Valid","source":"t","payload":{},"emitted_at_ms":0}"#,
    )
    .unwrap();
    assert!(matches!(inbox.read(&p), Err(InboxError::Malformed { .. })));
}
