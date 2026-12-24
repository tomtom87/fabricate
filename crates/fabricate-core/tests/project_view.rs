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

// ---- merge train (merge-train-status) ----

/// No merge-train state at all: the section is the empty/null values,
/// not an error.
#[test]
fn merge_train_is_empty_when_the_merge_train_state_is_absent() {
    let (_dir, cfg) = factory();
    let v = project_view::project_status(&cfg).expect("the status");
    assert_eq!(
        v["merge_train"],
        json!({
            "queue": [],
            "queued": 0,
            "head": null,
            "deploy": null,
            "failed": []
        })
    );
}

/// The merge-train queue, written in queue order (not number order): the
/// head names its recorded commit, the middle entry names none, the tail
/// does.
#[test]
fn merge_train_queue_shows_positions_states_head_and_count() {
    let (_dir, cfg) = factory();
    write_json(
        &cfg.factory.state_root.join("state/merge-train/queue.json"),
        &[
            json!({ "ticket": "GH-13", "number": 103, "commit": "c3head" }),
            json!({ "ticket": "GH-11", "number": 101 }),
            json!({ "ticket": "GH-12", "number": 102, "commit": "c2tail" }),
        ],
    );

    let v = project_view::project_status(&cfg).expect("the status");
    assert_eq!(
        v["merge_train"]["queue"],
        json!([
            { "position": 1, "ticket": "GH-13", "number": 103, "commit": "c3head", "state": "head" },
            { "position": 2, "ticket": "GH-11", "number": 101, "commit": null, "state": "queued" },
            { "position": 3, "ticket": "GH-12", "number": 102, "commit": "c2tail", "state": "queued" }
        ])
    );
    assert_eq!(v["merge_train"]["queued"], json!(3));
    assert_eq!(
        v["merge_train"]["head"],
        json!({ "ticket": "GH-13", "number": 103, "commit": "c3head" })
    );
}

/// The deploy the status shows is the most recently written record in
/// `deploy/` — its modification time, not its pull request number,
/// decides — and the record's `output` is never copied into the status.
#[test]
fn merge_train_deploy_is_the_latest_record_without_output() {
    let (_dir, cfg) = factory();
    let deploy = cfg.factory.state_root.join("state/merge-train/deploy");
    write_json(
        &deploy.join("101.json"),
        &json!({
            "ticket": "GH-1", "number": 101, "commit": "c101",
            "ok": true, "exit_code": 0, "timed_out": false,
            "output": "first deploy output"
        }),
    );
    // The lower-numbered record is written later, so its modification
    // time is the latest and it is the one the status shows.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    write_json(
        &deploy.join("100.json"),
        &json!({
            "ticket": "GH-2", "number": 100, "commit": "c100",
            "ok": false, "exit_code": 2, "timed_out": true,
            "output": "second deploy output"
        }),
    );

    let v = project_view::project_status(&cfg).expect("the status");
    assert_eq!(
        v["merge_train"]["deploy"],
        json!({
            "ticket": "GH-2", "number": 100, "commit": "c100",
            "ok": false, "exit_code": 2, "timed_out": true
        })
    );
    // The record keeps its output on disk; the status never carries it.
    assert!(v["merge_train"]["deploy"].get("output").is_none());
}

/// The dropped heads of `failed.json` are listed in file order.
#[test]
fn merge_train_failed_lists_the_dropped_heads() {
    let (_dir, cfg) = factory();
    write_json(
        &cfg.factory.state_root.join("state/merge-train/failed.json"),
        &[
            json!({ "ticket": "GH-7", "number": 107, "reason": "rebase conflict", "refused": false }),
            json!({ "ticket": "GH-8", "number": 108, "reason": "merge refused", "refused": true }),
        ],
    );

    let v = project_view::project_status(&cfg).expect("the status");
    assert_eq!(
        v["merge_train"]["failed"],
        json!([
            { "ticket": "GH-7", "number": 107, "reason": "rebase conflict", "refused": false },
            { "ticket": "GH-8", "number": 108, "reason": "merge refused", "refused": true }
        ])
    );
}

/// A malformed `queue.json` gives the empty queue; the status still
/// succeeds and the rest of it is intact.
#[test]
fn merge_train_malformed_queue_json_gives_an_empty_queue_and_status_still_succeeds() {
    let (_dir, cfg) = factory();
    let path = cfg.factory.state_root.join("state/merge-train/queue.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{ not a queue").unwrap();

    let v = project_view::project_status(&cfg).expect("the status still succeeds");
    assert_eq!(v["merge_train"]["queue"], json!([]));
    assert_eq!(v["merge_train"]["queued"], json!(0));
    assert!(v["merge_train"]["head"].is_null());
    // The rest of the status is intact.
    assert_eq!(v["tickets"]["total"], json!(0));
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
            "coverage_percent": 87.5,
            "merge_train": { "queued": 0, "head": null, "deploy_ok": null }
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
            "coverage_percent": null,
            "merge_train": { "queued": 0, "head": null, "deploy_ok": null }
        })
    );
}

/// The summary carries the merge train's count, the head's ticket and
/// the last deploy's ok — and nothing else of the section.
#[test]
fn summarize_carries_the_merge_train_queued_head_and_deploy_ok() {
    let status = json!({
        "factory": "pv",
        "tickets": {
            "total": 0, "open": 0, "closed": 0, "in_progress": 0,
            "held_gates": 0, "escalated": 0, "awaiting_pm": 0, "items": []
        },
        "merge_train": {
            "queue": [
                { "position": 1, "ticket": "GH-9", "number": 109, "commit": "c", "state": "head" },
                { "position": 2, "ticket": "GH-10", "number": 110, "commit": null, "state": "queued" }
            ],
            "queued": 2,
            "head": { "ticket": "GH-9", "number": 109, "commit": "c" },
            "deploy": { "ticket": "GH-8", "number": 108, "commit": "c8", "ok": false, "exit_code": 1, "timed_out": false },
            "failed": []
        }
    });
    assert_eq!(
        project_view::summarize(&status)["merge_train"],
        json!({ "queued": 2, "head": "GH-9", "deploy_ok": false })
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

// ---- ci section (ci-status) ----

/// The `ci` items: one entry per open ticket that has a `ci.*` event,
/// in `tickets.items` order, each entry the ticket's latest `ci.*`
/// result — a later `ci.*` event replaces the earlier one — and an
/// open ticket without a `ci.*` event is left out.
#[test]
fn ci_items_shows_the_latest_ci_result_of_each_open_ticket() {
    let (_dir, cfg) = factory();
    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    open_ticket_at(&inbox, &cfg, "T-1", "One");
    open_ticket_at(&inbox, &cfg, "T-2", "Two");
    open_ticket_at(&inbox, &cfg, "T-3", "Three");
    open_ticket_at(&inbox, &cfg, "T-4", "Four");

    // T-1: pending first, then passed; the passed result is the latest.
    inbox
        .emit(
            &Event::new(
                "ci.pending",
                "worker",
                json!({
                    "ticket": "T-1", "number": 7, "commit": "aaa111",
                    "missing": ["CI / docs"]
                }),
            )
            .unwrap(),
        )
        .unwrap();
    inbox
        .emit(
            &Event::new(
                "ci.passed",
                "worker",
                json!({ "ticket": "T-1", "number": 7, "commit": "bbb222" }),
            )
            .unwrap(),
        )
        .unwrap();
    // T-2: one failing read.
    inbox
        .emit(
            &Event::new(
                "ci.failed",
                "worker",
                json!({
                    "ticket": "T-2", "number": 8, "commit": "ccc333",
                    "failing": [{ "name": "ci/build", "url": "https://ci.example.com/build/8" }]
                }),
            )
            .unwrap(),
        )
        .unwrap();
    // T-3: one timed-out read, with the other failing checks listed.
    inbox
        .emit(
            &Event::new(
                "ci.timed_out",
                "worker",
                json!({
                    "ticket": "T-3", "number": 9, "commit": "ddd444",
                    "timed_out": [{ "name": "CI / test", "url": "https://github.com/o/n/runs/9" }],
                    "failing": [{ "name": "ci/lint", "url": "https://ci.example.com/lint/9" }]
                }),
            )
            .unwrap(),
        )
        .unwrap();
    // T-4: open, but no `ci.*` event.

    let v = project_view::project_status(&cfg).expect("the status");

    // The four tickets are all open, in the order the status lists them.
    assert_eq!(v["tickets"]["open"], json!(4));
    let tickets = v["tickets"]["items"].as_array().unwrap();
    assert_eq!(
        tickets
            .iter()
            .map(|t| t["ticket"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["T-1", "T-2", "T-3", "T-4"]
    );

    // The `ci` section: one entry per open ticket with a `ci.*` result,
    // in `tickets.items` order, each the ticket's latest `ci.*` event.
    assert_eq!(
        v["ci"],
        json!({
            "items": [
                {
                    "ticket": "T-1",
                    "status": "passed",
                    "event": "ci.passed",
                    "number": 7,
                    "commit": "bbb222",
                    "missing": [],
                    "failing": [],
                    "timed_out": [],
                    "refused": false,
                    "reason": null
                },
                {
                    "ticket": "T-2",
                    "status": "failed",
                    "event": "ci.failed",
                    "number": 8,
                    "commit": "ccc333",
                    "missing": [],
                    "failing": [{ "name": "ci/build", "url": "https://ci.example.com/build/8" }],
                    "timed_out": [],
                    "refused": false,
                    "reason": null
                },
                {
                    "ticket": "T-3",
                    "status": "timed_out",
                    "event": "ci.timed_out",
                    "number": 9,
                    "commit": "ddd444",
                    "missing": [],
                    "failing": [{ "name": "ci/lint", "url": "https://ci.example.com/lint/9" }],
                    "timed_out": [{ "name": "CI / test", "url": "https://github.com/o/n/runs/9" }],
                    "refused": false,
                    "reason": null
                }
            ]
        })
    );
}

/// No `ci.*` events at all: the section is `{"items": []}`, even with
/// open tickets.
#[test]
fn ci_items_is_empty_without_ci_events() {
    let (_dir, cfg) = factory();
    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    open_ticket_at(&inbox, &cfg, "T-1", "One");
    open_ticket_at(&inbox, &cfg, "T-2", "Two");

    let v = project_view::project_status(&cfg).expect("the status");
    assert_eq!(v["tickets"]["open"], json!(2));
    assert_eq!(v["ci"], json!({ "items": [] }));
}

/// A later `ci.*` event for the same ticket replaces the earlier result:
/// the status shows only the latest.
#[test]
fn a_later_ci_passed_replaces_the_earlier_result() {
    let (_dir, cfg) = factory();
    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    open_ticket_at(&inbox, &cfg, "T-1", "One");

    inbox
        .emit(
            &Event::new(
                "ci.failed",
                "worker",
                json!({
                    "ticket": "T-1", "number": 5, "commit": "old111",
                    "failing": [{ "name": "ci/build", "url": "https://ci.example.com/build/5" }]
                }),
            )
            .unwrap(),
        )
        .unwrap();
    inbox
        .emit(
            &Event::new(
                "ci.passed",
                "worker",
                json!({ "ticket": "T-1", "number": 6, "commit": "new222" }),
            )
            .unwrap(),
        )
        .unwrap();

    let v = project_view::project_status(&cfg).expect("the status");
    assert_eq!(
        v["ci"],
        json!({
            "items": [
                {
                    "ticket": "T-1",
                    "status": "passed",
                    "event": "ci.passed",
                    "number": 6,
                    "commit": "new222",
                    "missing": [],
                    "failing": [],
                    "timed_out": [],
                    "refused": false,
                    "reason": null
                }
            ]
        })
    );
}

/// `ci.pending` and `ci.timed_out` map to their statuses, carrying
/// their payload arrays.
#[test]
fn ci_pending_and_ci_timed_out_map_to_their_statuses() {
    let (_dir, cfg) = factory();
    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    open_ticket_at(&inbox, &cfg, "T-1", "One");
    open_ticket_at(&inbox, &cfg, "T-2", "Two");

    inbox
        .emit(
            &Event::new(
                "ci.pending",
                "worker",
                json!({
                    "ticket": "T-1", "number": 1, "commit": "p111",
                    "missing": ["CI / docs"]
                }),
            )
            .unwrap(),
        )
        .unwrap();
    inbox
        .emit(
            &Event::new(
                "ci.timed_out",
                "worker",
                json!({
                    "ticket": "T-2", "number": 2, "commit": "p222",
                    "timed_out": [{ "name": "CI / test", "url": "https://github.com/o/n/runs/2" }]
                }),
            )
            .unwrap(),
        )
        .unwrap();

    let v = project_view::project_status(&cfg).expect("the status");
    assert_eq!(
        v["ci"],
        json!({
            "items": [
                {
                    "ticket": "T-1",
                    "status": "pending",
                    "event": "ci.pending",
                    "number": 1,
                    "commit": "p111",
                    "missing": ["CI / docs"],
                    "failing": [],
                    "timed_out": [],
                    "refused": false,
                    "reason": null
                },
                {
                    "ticket": "T-2",
                    "status": "timed_out",
                    "event": "ci.timed_out",
                    "number": 2,
                    "commit": "p222",
                    "missing": [],
                    "failing": [],
                    "timed_out": [{ "name": "CI / test", "url": "https://github.com/o/n/runs/2" }],
                    "refused": false,
                    "reason": null
                }
            ]
        })
    );
}

/// A refused read is a `ci.failed` with `refused: true` and the forge's
/// reason.
#[test]
fn a_refused_ci_read_gives_refused_and_the_reason() {
    let (_dir, cfg) = factory();
    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    open_ticket_at(&inbox, &cfg, "T-1", "One");

    inbox
        .emit(
            &Event::new(
                "ci.failed",
                "worker",
                json!({
                    "ticket": "T-1", "number": 3, "commit": "r333",
                    "refused": true, "reason": "401: token expired"
                }),
            )
            .unwrap(),
        )
        .unwrap();

    let v = project_view::project_status(&cfg).expect("the status");
    assert_eq!(
        v["ci"],
        json!({
            "items": [
                {
                    "ticket": "T-1",
                    "status": "failed",
                    "event": "ci.failed",
                    "number": 3,
                    "commit": "r333",
                    "missing": [],
                    "failing": [],
                    "timed_out": [],
                    "refused": true,
                    "reason": "401: token expired"
                }
            ]
        })
    );
}

/// A closed ticket with a `ci.*` event is left out of the `ci` items.
#[test]
fn a_closed_tickets_ci_result_is_left_out() {
    let (_dir, cfg) = factory();
    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    open_ticket_at(&inbox, &cfg, "T-1", "One");
    open_ticket_at(&inbox, &cfg, "T-2", "Two");

    // Both get a `ci.*` event; T-2 is then closed (its record removed).
    inbox
        .emit(
            &Event::new(
                "ci.passed",
                "worker",
                json!({ "ticket": "T-1", "number": 1, "commit": "c111" }),
            )
            .unwrap(),
        )
        .unwrap();
    inbox
        .emit(
            &Event::new(
                "ci.failed",
                "worker",
                json!({
                    "ticket": "T-2", "number": 2, "commit": "c222",
                    "failing": [{ "name": "ci/build", "url": "https://ci.example.com/build/2" }]
                }),
            )
            .unwrap(),
        )
        .unwrap();
    std::fs::remove_file(cfg.factory.state_root.join("state/tickets/T-2.json")).unwrap();

    let v = project_view::project_status(&cfg).expect("the status");
    assert_eq!(v["tickets"]["open"], json!(1));
    assert_eq!(
        v["ci"],
        json!({
            "items": [
                {
                    "ticket": "T-1",
                    "status": "passed",
                    "event": "ci.passed",
                    "number": 1,
                    "commit": "c111",
                    "missing": [],
                    "failing": [],
                    "timed_out": [],
                    "refused": false,
                    "reason": null
                }
            ]
        })
    );
}

/// The `ci` section is read-only: with `ci.*` events present, the status
/// shows them and the state tree is unchanged by the call.
#[test]
fn project_status_with_ci_events_writes_nothing() {
    let (_dir, cfg) = factory();
    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    open_ticket_at(&inbox, &cfg, "T-1", "One");
    inbox
        .emit(
            &Event::new(
                "ci.pending",
                "worker",
                json!({
                    "ticket": "T-1", "number": 4, "commit": "w444",
                    "missing": ["CI / docs"]
                }),
            )
            .unwrap(),
        )
        .unwrap();

    let before = listing(&cfg.factory.state_root);
    let v = project_view::project_status(&cfg).expect("the status");
    assert_eq!(
        v["ci"],
        json!({
            "items": [
                {
                    "ticket": "T-1",
                    "status": "pending",
                    "event": "ci.pending",
                    "number": 4,
                    "commit": "w444",
                    "missing": ["CI / docs"],
                    "failing": [],
                    "timed_out": [],
                    "refused": false,
                    "reason": null
                }
            ]
        })
    );
    // The state tree is unchanged by reading the status.
    assert_eq!(listing(&cfg.factory.state_root), before);
}
