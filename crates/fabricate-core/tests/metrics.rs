//! Local-only metrics and the event log tail (s19): a pure summary over
//! the stored events, plus the read-only `collect` and `tail` on an inbox.
//! `emitted_at_ms` is set by hand for determinism; no timers anywhere.

use std::collections::BTreeMap;

use fabricate_core::event::Event;
use fabricate_core::inbox::Inbox;
use fabricate_core::lanes::FinishStatus;
use fabricate_core::metrics::{self, Metrics};
use serde_json::json;

fn at(mut e: Event, ms: u64) -> Event {
    e.emitted_at_ms = ms;
    e
}

fn ev(kind: &str, ms: u64) -> Event {
    at(Event::new(kind, "test", json!({})).unwrap(), ms)
}

fn kinds(pairs: &[(&str, u64)]) -> BTreeMap<String, u64> {
    pairs.iter().map(|(k, n)| ((*k).to_owned(), *n)).collect()
}

#[test]
fn summarize_counts_kinds_gates_and_code() {
    let events = vec![
        ev("gate.passed", 100),
        ev("code.done", 200),
        ev("gate.passed", 300),
        ev("gate.failed", 400),
        ev("code.failed", 500),
        ev("code.rejected", 600),
        ev("code.escalated", 700),
        ev("code.failed", 800),
        ev("spec.saved", 900),
    ];
    let m = metrics::summarize(&events, 4, None);
    assert_eq!(m.events, 9);
    assert_eq!(m.rejected, 4);
    assert_eq!(m.first_ms, Some(100));
    assert_eq!(m.last_ms, Some(900));
    assert_eq!(
        m.kinds,
        kinds(&[
            ("code.done", 1),
            ("code.escalated", 1),
            ("code.failed", 2),
            ("code.rejected", 1),
            ("gate.failed", 1),
            ("gate.passed", 2),
            ("spec.saved", 1),
        ])
    );
    assert_eq!(m.gate.passed, 2);
    assert_eq!(m.gate.failed, 1);
    assert_eq!(m.code.done, 1);
    assert_eq!(m.code.failed, 2);
    assert_eq!(m.code.rejected, 1);
    assert_eq!(m.code.escalated, 1);
    assert!(m.lanes.is_empty());
}

#[test]
fn summarize_lane_durations() {
    let a = at(Event::job_claimed("coder", "A", 0), 1000);
    let fa = at(Event::job_finished("coder", "A", FinishStatus::Ok), 1600);
    let b = at(Event::job_claimed("coder", "B", 1), 2000);
    let fb = at(
        Event::job_finished("coder", "B", FinishStatus::Failed),
        2100,
    );
    let fc = at(Event::job_finished("coder", "C", FinishStatus::Ok), 3000);
    let r = at(Event::job_claimed("reviewer", "R", 0), 4000);
    let events = vec![a, fa, b, fb, fc, r];
    let m = metrics::summarize(&events, 0, None);

    let coder = &m.lanes["coder"];
    assert_eq!(coder.claimed, 2);
    assert_eq!(coder.finished_ok, 2);
    assert_eq!(coder.finished_failed, 1);
    assert_eq!(coder.durations.count, 2);
    assert_eq!(coder.durations.total_ms, 700);
    assert_eq!(coder.durations.min_ms, Some(100));
    assert_eq!(coder.durations.max_ms, Some(600));
    assert_eq!(coder.durations.mean_ms, Some(350));

    // A lane with only claims has no durations.
    let reviewer = &m.lanes["reviewer"];
    assert_eq!(reviewer.claimed, 1);
    assert_eq!(reviewer.finished_ok, 0);
    assert_eq!(reviewer.finished_failed, 0);
    assert_eq!(reviewer.durations.count, 0);
    assert_eq!(reviewer.durations.total_ms, 0);
    assert_eq!(reviewer.durations.min_ms, None);
    assert_eq!(reviewer.durations.max_ms, None);
    assert_eq!(reviewer.durations.mean_ms, None);
}

#[test]
fn summarize_since_filters_older_events() {
    let claim = at(Event::job_claimed("coder", "A", 0), 1000);
    let finish = at(Event::job_finished("coder", "A", FinishStatus::Ok), 1600);
    let events = vec![claim, finish];

    // The claim is before the cutoff: only the finish counts, and without
    // the counted claim it adds no duration.
    let m = metrics::summarize(&events, 0, Some(1500));
    assert_eq!(m.events, 1);
    assert_eq!(m.first_ms, Some(1600));
    assert_eq!(m.last_ms, Some(1600));
    assert_eq!(m.kinds, kinds(&[("job.finished", 1)]));
    let coder = &m.lanes["coder"];
    assert_eq!(coder.claimed, 0);
    assert_eq!(coder.finished_ok, 1);
    assert_eq!(coder.durations.count, 0);
    assert_eq!(coder.durations.mean_ms, None);

    // A cutoff at the claim keeps both, and the duration is back.
    let m = metrics::summarize(&events, 0, Some(1000));
    assert_eq!(m.events, 2);
    assert_eq!(m.lanes["coder"].durations.count, 1);
    assert_eq!(m.lanes["coder"].durations.total_ms, 600);
}

#[test]
fn summarize_empty_is_all_zero() {
    assert_eq!(metrics::summarize(&[], 0, None), Metrics::default());
}

#[test]
fn collect_reads_pending_processed_and_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(dir.path()).unwrap();
    let a = Event::new("gate.passed", "test", json!({})).unwrap();
    let b = Event::new("spec.saved", "test", json!({})).unwrap();
    let c = Event::new("code.failed", "test", json!({})).unwrap();
    let pa = inbox.emit(&a).unwrap();
    inbox.emit(&b).unwrap();
    let pc = inbox.emit(&c).unwrap();
    inbox.mark_processed(&pa).unwrap();
    inbox.mark_rejected(&pc, "no route").unwrap();

    let m = metrics::collect(&inbox, None).unwrap();
    assert_eq!(m.events, 2, "one pending, one processed");
    assert_eq!(m.rejected, 1);
    assert_eq!(m.kinds, kinds(&[("gate.passed", 1), ("spec.saved", 1)]));

    // A malformed event file is skipped silently.
    std::fs::write(
        inbox.events_dir().join("event-0000000000000-bad.json"),
        "{not json",
    )
    .unwrap();
    let m = metrics::collect(&inbox, None).unwrap();
    assert_eq!(m.events, 2);
    assert_eq!(m.rejected, 1);
}

#[test]
fn tail_returns_last_n_in_order_and_filters_by_kind() {
    let dir = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(dir.path()).unwrap();
    for (kind, i) in [
        ("gate.passed", 0u32),
        ("gate.failed", 1),
        ("spec.saved", 2),
        ("gate.passed", 3),
        ("code.done", 4),
    ] {
        inbox
            .emit(&Event::new(kind, "test", json!({ "i": i })).unwrap())
            .unwrap();
    }

    let t = metrics::tail(&inbox, 3, None).unwrap();
    let got: Vec<_> = t.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(got, ["spec.saved", "gate.passed", "code.done"]);

    let t = metrics::tail(&inbox, 10, Some("gate.*")).unwrap();
    let got: Vec<_> = t.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(got, ["gate.passed", "gate.failed", "gate.passed"]);

    let t = metrics::tail(&inbox, 10, Some("gate.passed")).unwrap();
    let got: Vec<_> = t.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(got, ["gate.passed", "gate.passed"]);

    // An exact filter that is not a kind matches nothing.
    assert!(metrics::tail(&inbox, 10, Some("gate")).unwrap().is_empty());
}

#[test]
fn tail_kind_prefix_includes_the_dot() {
    let dir = tempfile::tempdir().unwrap();
    let inbox = Inbox::open(dir.path()).unwrap();
    for (kind, i) in [("gate.passed", 0u32), ("gatex.y", 1), ("gate.failed", 2)] {
        inbox
            .emit(&Event::new(kind, "test", json!({ "i": i })).unwrap())
            .unwrap();
    }

    let t = metrics::tail(&inbox, 10, Some("gate.*")).unwrap();
    let got: Vec<_> = t.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(got, ["gate.passed", "gate.failed"]);
}
