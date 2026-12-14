//! The project status (s22): the version, the repo, the ticket counts,
//! the gate pass rate and everything waiting on a human. Read-only.

use fabricate_core::config::{Config, GateKind};
use fabricate_core::event::Event;
use fabricate_core::gate::{CheckResult, CheckStatus, GateRecord, GateReport, GateStatus};
use fabricate_core::inbox::Inbox;
use fabricate_core::lanes::{Job, LaneState, RunningJob};
use fabricate_core::pm::{PmRecord, PmStatus};
use fabricate_core::probe::Backend;
use fabricate_core::project_view;
use fabricate_core::ticket_view;
use fabricate_core::tickets::TicketRecord;
use serde::Serialize;
use serde_json::{json, Value};

/// A tempdir factory with one lane, loaded the way the daemon loads it.
fn factory() -> (tempfile::TempDir, Config) {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg_path,
        "[factory]\nname = \"pv\"\nstate_root = \"state\"\n\n\
         [[lanes]]\nname = \"coder\"\nslots = 1\n",
    )
    .unwrap();
    let mut cfg = Config::load(&cfg_path).unwrap();
    cfg.resolve_paths(dir.path());
    (dir, cfg)
}

/// Write one state file as JSON, creating its parent directories.
fn write_json(path: &std::path::Path, value: &impl Serialize) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

/// Every file under `root`, relative to it, sorted.
fn listing(root: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let p = entry.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push(p.strip_prefix(root).unwrap().to_string_lossy().into_owned());
            }
        }
    }
    out.sort();
    out
}

/// The three-ticket state: A open with a held gate and an awaiting plant
/// manager, B open with a running job whose event is B's last event
/// (`gate.escalated`), C tracked but closed. Plus the gate history:
/// three passes and one fail, naming no ticket.
fn three_tickets(cfg: &Config) {
    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    let fetched_a = Event::new(
        "issue.fetched",
        "cli",
        json!({ "ticket": "T-A", "title": "Alpha work" }),
    )
    .unwrap();
    let held_a = Event::new("gate.held", "cli", json!({ "ticket": "T-A" })).unwrap();
    let fetched_b = Event::new(
        "issue.fetched",
        "cli",
        json!({ "ticket": "T-B", "title": "Beta work" }),
    )
    .unwrap();
    let escalated_b = Event::new("gate.escalated", "cli", json!({ "ticket": "T-B" })).unwrap();
    let fetched_c = Event::new(
        "issue.fetched",
        "cli",
        json!({ "ticket": "T-C", "title": "Gamma work" }),
    )
    .unwrap();
    for e in [&fetched_a, &held_a, &fetched_b, &escalated_b, &fetched_c] {
        inbox.emit(e).unwrap();
    }
    for _ in 0..3 {
        inbox
            .emit(&Event::new("gate.passed", "cli", json!({})).unwrap())
            .unwrap();
    }
    inbox
        .emit(&Event::new("gate.failed", "cli", json!({})).unwrap())
        .unwrap();

    write_json(
        &cfg.factory.state_root.join("state/tickets/T-A.json"),
        &TicketRecord {
            ticket: "T-A".into(),
            branch: "fabricate/T-A".into(),
            path: cfg.factory.state_root.join("wt/T-A"),
            backend: Backend::Plain,
            reason: "test".into(),
            base: None,
            event_id: fetched_a.id.clone(),
        },
    );
    write_json(
        &cfg.factory.state_root.join("state/tickets/T-B.json"),
        &TicketRecord {
            ticket: "T-B".into(),
            branch: "fabricate/T-B".into(),
            path: cfg.factory.state_root.join("wt/T-B"),
            backend: Backend::Plain,
            reason: "test".into(),
            base: None,
            event_id: fetched_b.id.clone(),
        },
    );
    write_json(
        &cfg.factory.state_root.join("state/gates/T-A.json"),
        &GateRecord {
            ticket: "T-A".into(),
            spec_hash: "0".into(),
            failures: 0,
            status: GateStatus::Held,
            refs: json!({}),
            history: vec![],
        },
    );
    write_json(
        &cfg.factory
            .state_root
            .join("state/plant-manager/T-A/record.json"),
        &PmRecord {
            ticket: "T-A".into(),
            status: PmStatus::Awaiting,
            revision: 1,
            refs: json!({ "ticket": "T-A" }),
            reviews: vec![],
            decisions: vec![],
        },
    );
    // B's running job: the lane's running entry names B's last event.
    write_json(
        &cfg.factory.state_root.join("state/lanes/coder.json"),
        &LaneState {
            lane: "coder".into(),
            slots: 1,
            queued: vec![],
            running: vec![RunningJob {
                job: Job {
                    event_id: escalated_b.id.clone(),
                    kind: escalated_b.kind.clone(),
                    source: escalated_b.source.clone(),
                },
                slot: 0,
            }],
        },
    );
}

#[test]
fn empty_factory_is_all_zero() {
    let (_dir, cfg) = factory();
    let v = project_view::project_status(&cfg).expect("the status");
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["factory"], "pv");
    assert!(v["repo"].is_null());
    assert_eq!(
        v["tickets"],
        json!({
            "total": 0, "open": 0, "closed": 0, "in_progress": 0,
            "held_gates": 0, "escalated": 0, "awaiting_pm": 0, "items": []
        })
    );
    assert_eq!(
        v["gates"],
        json!({ "passed": 0, "failed": 0, "pass_rate_percent": null })
    );
    assert_eq!(
        v["code"],
        json!({ "done": 0, "failed": 0, "rejected": 0, "escalated": 0 })
    );
    assert_eq!(v["attention"], json!([]));
}

#[test]
fn three_tickets_count_and_attention() {
    let (_dir, cfg) = factory();
    three_tickets(&cfg);
    let v = project_view::project_status(&cfg).expect("the status");

    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["factory"], "pv");
    assert!(v["repo"].is_null());
    assert_eq!(
        v["tickets"],
        json!({
            "total": 3,
            "open": 2,
            "closed": 1,
            "in_progress": 1,
            "held_gates": 1,
            "escalated": 1,
            "awaiting_pm": 1,
            "items": [
                {
                    "ticket": "T-A",
                    "title": "Alpha work",
                    "stage": "gate",
                    "status": "gate.held",
                    "gate": "held",
                    "pm": "awaiting",
                    "pr": null,
                    "in_progress": false
                },
                {
                    "ticket": "T-B",
                    "title": "Beta work",
                    "stage": "gate",
                    "status": "gate.escalated",
                    "gate": null,
                    "pm": null,
                    "pr": null,
                    "in_progress": true
                }
            ]
        })
    );
    assert_eq!(
        v["attention"],
        json!([
            {
                "ticket": "T-A", "title": "Alpha work",
                "kind": "awaiting_pm",
                "reason": "plant manager decision pending"
            },
            {
                "ticket": "T-A", "title": "Alpha work",
                "kind": "held_gate",
                "reason": "gate held, waiting for a pass/fail resolve"
            },
            {
                "ticket": "T-B", "title": "Beta work",
                "kind": "escalated",
                "reason": "escalated: gate.escalated"
            }
        ])
    );
    assert_eq!(
        v["gates"],
        json!({ "passed": 3, "failed": 1, "pass_rate_percent": 75 })
    );
    assert_eq!(
        v["code"],
        json!({ "done": 0, "failed": 0, "rejected": 0, "escalated": 0 })
    );
}

#[test]
fn counts_match_ticket_view_and_it_writes_nothing() {
    let (_dir, cfg) = factory();
    three_tickets(&cfg);
    let first = project_view::project_status(&cfg).expect("the status");

    // Spot check against the ticket list the status reuses.
    let list: Vec<Value> = ticket_view::list(&cfg).expect("the ticket list");
    let open = list.iter().filter(|t| t["open"] == json!(true)).count();
    assert_eq!(first["tickets"]["total"], list.len() as u64);
    assert_eq!(first["tickets"]["open"], open as u64);
    assert_eq!(first["tickets"]["closed"], (list.len() - open) as u64);

    // It writes nothing: the state tree is unchanged by a second call.
    let before = listing(&cfg.factory.state_root);
    let second = project_view::project_status(&cfg).expect("the status");
    assert_eq!(second, first);
    assert_eq!(listing(&cfg.factory.state_root), before);
}

/// Open one ticket: an `issue.fetched` (its title) plus a ticket record,
/// so the ticket is tracked and open.
fn open_ticket_at(inbox: &Inbox, cfg: &Config, ticket: &str, title: &str) {
    let fetched = Event::new(
        "issue.fetched",
        "cli",
        json!({ "ticket": ticket, "title": title }),
    )
    .unwrap();
    inbox.emit(&fetched).unwrap();
    write_json(
        &cfg.factory
            .state_root
            .join("state/tickets")
            .join(format!("{ticket}.json")),
        &TicketRecord {
            ticket: ticket.into(),
            branch: format!("fabricate/{ticket}"),
            path: cfg.factory.state_root.join("wt").join(ticket),
            backend: Backend::Plain,
            reason: "test".into(),
            base: None,
            event_id: fetched.id.clone(),
        },
    );
}

/// One gate check.
fn check(name: &str, status: CheckStatus, reason: &str) -> CheckResult {
    CheckResult {
        name: name.into(),
        kind: GateKind::Command,
        status,
        reason: reason.into(),
        ms: 1,
        tail: None,
        detail: Value::Null,
    }
}

/// One gate report.
fn report(checks: Vec<CheckResult>) -> GateReport {
    GateReport {
        event_id: "e".into(),
        source: "code.done".into(),
        verdict: GateStatus::Failed,
        checks,
        changed: vec![],
        reasons: vec![],
        resolved_by: None,
    }
}

/// Write one gate record.
fn write_gate(cfg: &Config, ticket: &str, history: Vec<GateReport>) {
    write_json(
        &cfg.factory
            .state_root
            .join("state/gates")
            .join(format!("{ticket}.json")),
        &GateRecord {
            ticket: ticket.into(),
            spec_hash: "0".into(),
            failures: 0,
            status: GateStatus::Failed,
            refs: json!({}),
            history,
        },
    );
}

#[test]
fn timing_now_ms_is_the_latest_event_and_existing_fields_hold() {
    let (_dir, cfg) = factory();
    three_tickets(&cfg);
    let v = project_view::project_status(&cfg).expect("the status");

    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    let history = inbox.history().unwrap();
    let max_ms = history.iter().map(|e| e.emitted_at_ms).max().unwrap_or(0);
    assert_eq!(v["timing"]["now_ms"], max_ms);

    // The open tickets, in open-list order.
    let tickets = v["timing"]["tickets"].as_array().unwrap();
    assert_eq!(tickets.len(), 2);
    assert_eq!(tickets[0]["ticket"], "T-A");
    assert_eq!(tickets[0]["title"], "Alpha work");
    // T-A's last event is the held gate: no completed ticket has a gate
    // duration, so the ETA is unknown.
    assert_eq!(tickets[0]["stage"], "gate");
    assert!(tickets[0]["eta_ms"].is_null());
    assert_eq!(tickets[1]["ticket"], "T-B");
    assert_eq!(tickets[1]["stage"], "gate");

    // The existing fields are unchanged.
    assert_eq!(v["tickets"]["total"], 3);
    assert_eq!(v["tickets"]["open"], 2);
    assert_eq!(
        v["gates"],
        json!({ "passed": 3, "failed": 1, "pass_rate_percent": 75 })
    );
    assert_eq!(v["attention"].as_array().unwrap().len(), 3);
}

#[test]
fn failing_checks_lists_the_latest_failures_of_open_tickets_only() {
    let (_dir, cfg) = factory();
    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    open_ticket_at(&inbox, &cfg, "T-F1", "Failing one");
    open_ticket_at(&inbox, &cfg, "T-F2", "Failing two");
    open_ticket_at(&inbox, &cfg, "T-F3", "Failing three");

    // T-F1: the latest report has two Fail checks and one Pass check.
    write_gate(
        &cfg,
        "T-F1",
        vec![report(vec![
            check("tests", CheckStatus::Fail, "tests failed"),
            check("lint", CheckStatus::Fail, "lint failed"),
            check("acceptance", CheckStatus::Pass, "acceptance passed"),
        ])],
    );
    // T-F2: an earlier report failed, but the latest has no failures.
    write_gate(
        &cfg,
        "T-F2",
        vec![
            report(vec![check("tests", CheckStatus::Fail, "an old failure")]),
            report(vec![check("tests", CheckStatus::Pass, "now passing")]),
        ],
    );
    // T-F3: closed, so its failing checks are not listed.
    write_gate(
        &cfg,
        "T-F3",
        vec![report(vec![check(
            "tests",
            CheckStatus::Fail,
            "a closed failure",
        )])],
    );
    std::fs::remove_file(cfg.factory.state_root.join("state/tickets/T-F3.json")).unwrap();

    let v = project_view::project_status(&cfg).expect("the status");
    assert_eq!(
        v["failing_checks"],
        json!([
            { "ticket": "T-F1", "title": "Failing one", "check": "tests", "reason": "tests failed" },
            { "ticket": "T-F1", "title": "Failing one", "check": "lint", "reason": "lint failed" }
        ])
    );
}

#[test]
fn bugs_lists_the_open_forge_tickets_labelled_bug() {
    let (_dir, cfg) = factory();
    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    open_ticket_at(&inbox, &cfg, "GH-1", "Bug one");
    open_ticket_at(&inbox, &cfg, "GH-2", "Bug two");
    open_ticket_at(&inbox, &cfg, "GH-3", "An enhancement");
    open_ticket_at(&inbox, &cfg, "GH-4", "No issue file");
    open_ticket_at(&inbox, &cfg, "T-X", "Not a forge ticket");

    let issues = cfg.factory.state_root.join("issues");
    std::fs::create_dir_all(&issues).unwrap();
    std::fs::write(
        issues.join("1.md"),
        "# Bug one\n\nIssue: 1\nTicket: GH-1\nLabels: bug, ui\n\nBody\n",
    )
    .unwrap();
    std::fs::write(
        issues.join("2.md"),
        "# Bug two\n\nIssue: 2\nTicket: GH-2\nLabels: Bug\n\nBody\n",
    )
    .unwrap();
    std::fs::write(
        issues.join("3.md"),
        "# An enhancement\n\nIssue: 3\nTicket: GH-3\nLabels: enhancement\n\nBody\n",
    )
    .unwrap();
    // GH-4 has no issue file.

    let before = listing(&cfg.factory.state_root);
    let v = project_view::project_status(&cfg).expect("the status");
    assert_eq!(v["bugs"]["open"], 2);
    assert_eq!(
        v["bugs"]["items"],
        json!([
            { "ticket": "GH-1", "title": "Bug one", "labels": ["bug", "ui"] },
            { "ticket": "GH-2", "title": "Bug two", "labels": ["Bug"] }
        ])
    );
    // It writes nothing: reading the issue files changes no state.
    assert_eq!(listing(&cfg.factory.state_root), before);
}

// ---- portfolio summary (s37a) ----

#[test]
fn summarize_copies_counts_and_derives_stages_overdue_and_coverage() {
    let status = json!({
        "factory": "pv",
        "tickets": {
            "total": 3, "open": 2, "closed": 1, "in_progress": 1,
            "held_gates": 0, "escalated": 0, "awaiting_pm": 0,
            "items": [
                { "ticket": "T-1", "title": "One", "stage": "plan", "status": "plan.open", "gate": null, "pm": null, "pr": null, "in_progress": true },
                { "ticket": "T-2", "title": "Two", "stage": "code", "status": "code.open", "gate": null, "pm": null, "pr": null, "in_progress": false }
            ]
        },
        "attention": [ { "ticket": "T-1" }, { "ticket": "T-2" } ],
        "timing": {
            "now_ms": 0,
            "tickets": [
                { "ticket": "T-1", "overdue": true },
                { "ticket": "T-2", "overdue": false }
            ]
        },
        "coverage": { "project": { "percent": 87.5 } }
    });
    assert_eq!(
        project_view::summarize(&status),
        json!({
            "factory": "pv",
            "tickets": {
                "total": 3, "open": 2, "closed": 1, "in_progress": 1,
                "held_gates": 0, "escalated": 0, "awaiting_pm": 0
            },
            "stages": { "plan": 1, "code": 1 },
            "overdue": ["T-1"],
            "attention": 2,
            "coverage_percent": 87.5
        })
    );
}

#[test]
fn summarize_of_an_empty_status_does_not_panic() {
    assert_eq!(
        project_view::summarize(&json!({})),
        json!({
            "factory": null,
            "tickets": {
                "total": 0, "open": 0, "closed": 0, "in_progress": 0,
                "held_gates": 0, "escalated": 0, "awaiting_pm": 0
            },
            "stages": {},
            "overdue": [],
            "attention": 0,
            "coverage_percent": null
        })
    );
}

#[test]
fn project_summary_matches_summarize_of_project_status() {
    let (_dir, cfg) = factory();
    let s = project_view::project_summary(&cfg).expect("the summary");
    assert_eq!(s["tickets"]["total"], json!(0));
    assert_eq!(s["stages"], json!({}));
    assert_eq!(s["overdue"], json!([]));
    assert!(s["coverage_percent"].is_null());
    assert_eq!(
        s,
        project_view::summarize(&project_view::project_status(&cfg).unwrap())
    );
}

#[test]
fn open_questions_are_the_attention_entries_awaiting_a_person() {
    let (_dir, cfg) = factory();
    three_tickets(&cfg);
    let v = project_view::project_status(&cfg).expect("the status");

    // The attention is T-A awaiting_pm, T-A held_gate, T-B escalated;
    // the open questions keep the first two, in order.
    assert_eq!(
        v["open_questions"],
        json!([
            {
                "ticket": "T-A", "title": "Alpha work",
                "kind": "awaiting_pm",
                "reason": "plant manager decision pending"
            },
            {
                "ticket": "T-A", "title": "Alpha work",
                "kind": "held_gate",
                "reason": "gate held, waiting for a pass/fail resolve"
            }
        ])
    );
}
