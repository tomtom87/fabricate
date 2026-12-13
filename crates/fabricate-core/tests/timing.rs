//! The stage timings and ETAs (s24): a pure function over the inbox
//! history and the open tickets. `emitted_at_ms` is set by hand for
//! determinism, like tests/metrics.rs; no timers anywhere.

use fabricate_core::event::Event;
use fabricate_core::timing;
use serde_json::{json, Value};

fn at(mut e: Event, ms: u64) -> Event {
    e.emitted_at_ms = ms;
    e
}

/// One event naming `ticket`, at `ms`.
fn ev(kind: &str, ticket: &str, ms: u64) -> Event {
    at(
        Event::new(kind, "test", json!({ "ticket": ticket })).unwrap(),
        ms,
    )
}

/// One open-ticket list entry, the shape ticket_view::list gives.
fn open_ticket(ticket: &str, title: &str) -> Value {
    json!({ "ticket": ticket, "title": title })
}

#[test]
fn empty_history_is_all_zero() {
    let v = timing::timing(&[], &[], 0);
    assert_eq!(
        v,
        json!({
            "stages": [
                { "stage": "ticket", "samples": 0, "median_ms": null },
                { "stage": "spec", "samples": 0, "median_ms": null },
                { "stage": "plan", "samples": 0, "median_ms": null },
                { "stage": "code", "samples": 0, "median_ms": null },
                { "stage": "pr", "samples": 0, "median_ms": null },
                { "stage": "gate", "samples": 0, "median_ms": null },
                { "stage": "pm", "samples": 0, "median_ms": null }
            ],
            "tickets": [],
            "now_ms": 0
        })
    );
}

#[test]
fn completed_tickets_give_stage_medians_in_pipeline_order() {
    let events = vec![
        // T-1: ticket 100, spec 100, code 100.
        ev("ticket.opened", "T-1", 100),
        ev("spec.saved", "T-1", 200),
        ev("code.done", "T-1", 300),
        ev("ticket.closed", "T-1", 400),
        // T-2: ticket 100, spec 300, code 300.
        ev("ticket.opened", "T-2", 100),
        ev("spec.saved", "T-2", 200),
        ev("code.done", "T-2", 500),
        ev("ticket.closed", "T-2", 800),
        // T-3: ticket 500, code 200 (no spec event).
        ev("ticket.opened", "T-3", 100),
        ev("code.done", "T-3", 600),
        ev("ticket.closed", "T-3", 800),
        // A non-pipeline stage is ignored for timing.
        ev("repo.cloned", "T-1", 50),
    ];
    let v = timing::timing(&events, &[], 0);
    let stages = v["stages"].as_array().unwrap();
    let names: Vec<&str> = stages
        .iter()
        .map(|s| s["stage"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["ticket", "spec", "plan", "code", "pr", "gate", "pm"]
    );
    // ticket: [100, 100, 500] -> the middle.
    assert_eq!(stages[0]["samples"], 3);
    assert_eq!(stages[0]["median_ms"], 100);
    // spec: [100, 300] -> the mean of both, integer division.
    assert_eq!(stages[1]["samples"], 2);
    assert_eq!(stages[1]["median_ms"], 200);
    // plan: no samples.
    assert_eq!(stages[2]["samples"], 0);
    assert!(stages[2]["median_ms"].is_null());
    // code: [100, 300, 200] -> the middle of 100, 200, 300.
    assert_eq!(stages[3]["samples"], 3);
    assert_eq!(stages[3]["median_ms"], 200);
    // pr, gate, pm: no samples.
    assert_eq!(stages[4]["samples"], 0);
    assert!(stages[4]["median_ms"].is_null());
    assert_eq!(stages[5]["samples"], 0);
    assert!(stages[5]["median_ms"].is_null());
    assert_eq!(stages[6]["samples"], 0);
    assert!(stages[6]["median_ms"].is_null());
}

#[test]
fn only_the_20_most_recently_closed_count() {
    // 21 completed tickets, closed in order T-0 .. T-20; the oldest
    // (T-0) must be excluded from the durations.
    let mut events = Vec::new();
    for i in 0..21u64 {
        let t = format!("T-{i}");
        events.push(ev("ticket.opened", &t, 0));
        events.push(ev("code.done", &t, 1000));
        events.push(ev("ticket.closed", &t, 1000 + i + 1));
    }
    let v = timing::timing(&events, &[], 0);
    assert_eq!(v["stages"][3]["samples"], 20);
}

#[test]
fn open_ticket_eta_sums_the_remaining_stage_medians() {
    let events = vec![
        // A completed ticket giving code, pr, gate and pm one sample of
        // 100 each.
        ev("ticket.opened", "T-D", 100),
        ev("code.done", "T-D", 200),
        ev("pr.opened", "T-D", 300),
        ev("gate.passed", "T-D", 400),
        ev("pm.decided", "T-D", 500),
        ev("ticket.closed", "T-D", 600),
        // An open ticket currently in the code stage.
        ev("ticket.opened", "T-O", 100),
        ev("code.done", "T-O", 200),
        // An open ticket whose only event is not a pipeline stage.
        ev("repo.cloned", "T-N", 100),
    ];
    let open = vec![
        open_ticket("T-O", "Open work"),
        open_ticket("T-N", "No stage"),
    ];
    let v = timing::timing(&events, &open, 1000);

    let tickets = v["tickets"].as_array().unwrap();
    assert_eq!(tickets.len(), 2);

    let o = &tickets[0];
    assert_eq!(o["ticket"], "T-O");
    assert_eq!(o["title"], "Open work");
    assert_eq!(o["stage"], "code");
    assert_eq!(o["in_stage_ms"], 800, "now_ms minus the code start");
    assert_eq!(o["remaining_stages"], json!(["code", "pr", "gate", "pm"]));
    assert_eq!(o["eta_ms"], 400, "the four medians of 100");

    let n = &tickets[1];
    assert_eq!(n["ticket"], "T-N");
    assert_eq!(n["title"], "No stage");
    assert!(n["stage"].is_null());
    assert!(n["in_stage_ms"].is_null());
    assert_eq!(n["remaining_stages"], json!([]));
    assert!(n["eta_ms"].is_null());
}

#[test]
fn eta_is_null_when_a_remaining_stage_has_no_samples() {
    let events = vec![
        // A completed ticket giving code a sample, but nothing to pr,
        // gate or pm.
        ev("ticket.opened", "T-E", 100),
        ev("code.done", "T-E", 200),
        ev("ticket.closed", "T-E", 300),
        // An open ticket in the code stage.
        ev("ticket.opened", "T-F", 100),
        ev("code.done", "T-F", 200),
    ];
    let open = vec![open_ticket("T-F", "Open work")];
    let v = timing::timing(&events, &open, 1000);
    let f = &v["tickets"][0];
    assert_eq!(f["stage"], "code");
    assert_eq!(f["remaining_stages"], json!(["code", "pr", "gate", "pm"]));
    assert!(f["eta_ms"].is_null(), "pr, gate and pm have no samples");
}
