//! The coverage view (s26): the latest coverage per open ticket and for the
//! project, with a short history for a sparkline. Pure and read-only.

use fabricate_core::config::{Config, GateCheck, GateKind};
use fabricate_core::coverage::coverage;
use fabricate_core::event::Event;
use fabricate_core::gate::{
    CheckResult, CheckStatus, GateReader, GateRecord, GateReport, GateStatus,
};
use fabricate_core::inbox::Inbox;
use fabricate_core::probe::Backend;
use fabricate_core::project_view;
use fabricate_core::ticket_view;
use fabricate_core::tickets::TicketRecord;
use serde::Serialize;
use serde_json::{json, Value};

const GAP: &str = "coverage is measured per gate run over the changed code files only; there is no whole-repo coverage";

// ---- builders ----------------------------------------------------------

/// A configured coverage check.
fn cov_check(name: Option<&str>, min: Option<u32>) -> GateCheck {
    GateCheck {
        name: name.map(str::to_owned),
        kind: GateKind::Coverage,
        command: vec!["cargo".into(), "llvm-cov".into()],
        report: None,
        min_percent: min,
        max_files: None,
        max_code_files: None,
        deny: vec![],
    }
}

/// A coverage check result carrying a detail.
fn cov_result(name: &str, status: CheckStatus, detail: Value) -> CheckResult {
    CheckResult {
        name: name.into(),
        kind: GateKind::Coverage,
        status,
        reason: "coverage".into(),
        ms: 1,
        tail: None,
        detail,
    }
}

/// A coverage detail: files as (hit, lines) pairs and an optional
/// min_percent.
fn detail(files: &[(u64, u64)], min: Option<u32>) -> Value {
    let files: Vec<Value> = files
        .iter()
        .map(|(hit, lines)| json!({ "file": "f.rs", "lines": lines, "hit": hit }))
        .collect();
    let mut d = json!({ "files": files, "report": "lcov.info" });
    if let Some(m) = min {
        d["min_percent"] = json!(m);
    }
    d
}

/// One gate report with the given event id and checks.
fn report(event_id: &str, checks: Vec<CheckResult>) -> GateReport {
    GateReport {
        event_id: event_id.into(),
        source: "code.done".into(),
        verdict: GateStatus::Failed,
        checks,
        changed: vec![],
        reasons: vec![],
        resolved_by: None,
    }
}

/// One gate record with a history.
fn record(ticket: &str, history: Vec<GateReport>) -> GateRecord {
    GateRecord {
        ticket: ticket.into(),
        spec_hash: "0".into(),
        failures: 0,
        status: GateStatus::Failed,
        refs: json!({}),
        history,
    }
}

/// An event with a hand-set id and emitted_at_ms.
fn event(id: &str, at_ms: u64) -> Event {
    let mut e = Event::new("code.done", "cli", json!({})).unwrap();
    e.id = id.into();
    e.emitted_at_ms = at_ms;
    e
}

// ---- the pure function -------------------------------------------------

#[test]
fn empty_is_all_null() {
    let v = coverage(&[], &[], &[], &[]);
    assert_eq!(v["configured"], false);
    assert!(v["min_percent"].is_null());
    assert!(v["project"].is_null());
    assert_eq!(v["tickets"], json!([]));
    assert_eq!(v["history_len"], 10);
    assert_eq!(v["gap"], GAP);
}

#[test]
fn configured_reflects_the_coverage_check() {
    let v = coverage(&[], &[], &[], &[cov_check(None, Some(70))]);
    assert_eq!(v["configured"], true);
    assert_eq!(v["min_percent"], 70);
}

#[test]
fn percent_is_total_hit_over_total_lines() {
    // (hit 8, lines 10) + (hit 5, lines 10) -> 13/20 -> 65.
    let gates = vec![record(
        "T-A",
        vec![report(
            "e1",
            vec![cov_result(
                "coverage",
                CheckStatus::Pass,
                detail(&[(8, 10), (5, 10)], Some(50)),
            )],
        )],
    )];
    let v = coverage(&gates, &[], &[], &[]);
    assert_eq!(v["project"]["percent"], 65);

    // No files -> percent null.
    let gates = vec![record(
        "T-A",
        vec![report(
            "e1",
            vec![cov_result(
                "coverage",
                CheckStatus::Fail,
                detail(&[], Some(50)),
            )],
        )],
    )];
    let v = coverage(&gates, &[], &[], &[]);
    assert!(v["project"]["percent"].is_null());
}

#[test]
fn per_ticket_latest_and_history() {
    // T-A: three reports, percents 10, 20, 30 (oldest first); the latest
    // failed. T-C is closed. T-N is open with no coverage result.
    let gates = vec![
        record(
            "T-A",
            vec![
                report(
                    "e1",
                    vec![cov_result(
                        "coverage",
                        CheckStatus::Pass,
                        detail(&[(1, 10)], Some(50)),
                    )],
                ),
                report(
                    "e2",
                    vec![cov_result(
                        "coverage",
                        CheckStatus::Pass,
                        detail(&[(2, 10)], Some(50)),
                    )],
                ),
                report(
                    "e3",
                    vec![cov_result(
                        "coverage",
                        CheckStatus::Fail,
                        detail(&[(3, 10)], Some(50)),
                    )],
                ),
            ],
        ),
        record(
            "T-C",
            vec![report(
                "e4",
                vec![cov_result(
                    "coverage",
                    CheckStatus::Pass,
                    detail(&[(9, 10)], Some(50)),
                )],
            )],
        ),
    ];
    let open = vec![
        json!({ "ticket": "T-A", "title": "Alpha" }),
        json!({ "ticket": "T-N", "title": "None" }),
    ];
    let v = coverage(&gates, &[], &open, &[]);

    // Only the open tickets, in open order.
    let tickets = v["tickets"].as_array().unwrap();
    assert_eq!(tickets.len(), 2);

    let a = &tickets[0];
    assert_eq!(a["ticket"], "T-A");
    assert_eq!(a["title"], "Alpha");
    assert_eq!(a["check"], "coverage");
    assert_eq!(a["percent"], 30);
    assert_eq!(a["status"], "fail");
    assert_eq!(a["passed"], false);
    assert_eq!(a["min_percent"], 50);
    assert_eq!(a["event_id"], "e3");
    assert!(a["at_ms"].is_null());
    assert_eq!(a["history"], json!([10, 20, 30]));

    // T-N: open but no coverage result -> nulls and an empty history.
    let n = &tickets[1];
    assert_eq!(n["ticket"], "T-N");
    assert_eq!(n["title"], "None");
    assert!(n["check"].is_null());
    assert!(n["percent"].is_null());
    assert!(n["min_percent"].is_null());
    assert!(n["status"].is_null());
    assert!(n["passed"].is_null());
    assert!(n["event_id"].is_null());
    assert!(n["at_ms"].is_null());
    assert_eq!(n["history"], json!([]));

    // The closed ticket T-C is not listed.
    assert!(tickets.iter().all(|t| t["ticket"] != "T-C"));
}

#[test]
fn history_is_capped_at_ten() {
    // Twelve samples with percents 1..=12.
    let reports: Vec<GateReport> = (1..=12u64)
        .map(|i| {
            report(
                &format!("e{i}"),
                vec![cov_result(
                    "coverage",
                    CheckStatus::Pass,
                    detail(&[(i, 100)], Some(50)),
                )],
            )
        })
        .collect();
    let gates = vec![record("T-A", reports)];
    let open = vec![json!({ "ticket": "T-A", "title": "Alpha" })];
    let v = coverage(&gates, &[], &open, &[]);
    assert_eq!(
        v["tickets"][0]["history"],
        json!([3, 4, 5, 6, 7, 8, 9, 10, 11, 12])
    );
}

#[test]
fn min_percent_falls_back_to_the_configured_check() {
    // The detail has no min_percent, so it falls back to the configured
    // coverage check with the same name.
    let checks = vec![cov_check(Some("coverage"), Some(70))];
    let gates = vec![record(
        "T-A",
        vec![report(
            "e1",
            vec![cov_result(
                "coverage",
                CheckStatus::Pass,
                detail(&[(5, 10)], None),
            )],
        )],
    )];
    let v = coverage(&gates, &[], &[], &checks);
    assert_eq!(v["project"]["min_percent"], 70);
}

#[test]
fn project_is_the_latest_sample_across_all_records() {
    // T-A's latest sample maps to an event at 100 ms; T-B's to 200 ms.
    let gates = vec![
        record(
            "T-A",
            vec![report(
                "eA",
                vec![cov_result(
                    "coverage",
                    CheckStatus::Pass,
                    detail(&[(5, 10)], Some(50)),
                )],
            )],
        ),
        record(
            "T-B",
            vec![report(
                "eB",
                vec![cov_result(
                    "coverage",
                    CheckStatus::Pass,
                    detail(&[(7, 10)], Some(50)),
                )],
            )],
        ),
    ];
    let events = vec![event("eA", 100), event("eB", 200)];
    let v = coverage(&gates, &events, &[], &[]);
    assert_eq!(v["project"]["ticket"], "T-B");
    assert_eq!(v["project"]["check"], "coverage");
    assert_eq!(v["project"]["percent"], 70);
    assert_eq!(v["project"]["event_id"], "eB");
    assert_eq!(v["project"]["at_ms"], 200);
}

#[test]
fn unknown_event_id_gives_null_at_ms() {
    // The report names an event that is not in the history.
    let gates = vec![record(
        "T-A",
        vec![report(
            "unknown",
            vec![cov_result(
                "coverage",
                CheckStatus::Pass,
                detail(&[(5, 10)], Some(50)),
            )],
        )],
    )];
    let v = coverage(&gates, &[], &[], &[]);
    assert_eq!(v["project"]["event_id"], "unknown");
    assert!(v["project"]["at_ms"].is_null());
}

#[test]
fn hold_status_is_hold_and_not_passed() {
    let gates = vec![record(
        "T-A",
        vec![report(
            "e1",
            vec![cov_result(
                "coverage",
                CheckStatus::Hold,
                detail(&[(5, 10)], Some(50)),
            )],
        )],
    )];
    let v = coverage(&gates, &[], &[], &[]);
    assert_eq!(v["project"]["status"], "hold");
    assert_eq!(v["project"]["passed"], false);
}

// ---- project_status integration ----------------------------------------

/// A tempdir factory with one lane, loaded the way the daemon loads it.
fn factory() -> (tempfile::TempDir, Config) {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg_path,
        "[factory]\nname = \"cov\"\nstate_root = \"state\"\n\n\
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

/// Write one gate record.
fn write_gate(cfg: &Config, ticket: &str, history: Vec<GateReport>) {
    write_json(
        &cfg.factory
            .state_root
            .join("state/gates")
            .join(format!("{ticket}.json")),
        &record(ticket, history),
    );
}

#[test]
fn project_status_has_the_coverage_field_and_writes_nothing() {
    let (_dir, cfg) = factory();
    let inbox = Inbox::open(&cfg.factory.state_root).unwrap();
    let fetched = Event::new(
        "issue.fetched",
        "cli",
        json!({ "ticket": "T-A", "title": "Alpha" }),
    )
    .unwrap();
    inbox.emit(&fetched).unwrap();
    write_json(
        &cfg.factory
            .state_root
            .join("state/tickets")
            .join("T-A.json"),
        &TicketRecord {
            ticket: "T-A".into(),
            branch: "fabricate/T-A".into(),
            path: cfg.factory.state_root.join("wt/T-A"),
            backend: Backend::Plain,
            reason: "test".into(),
            base: None,
            event_id: fetched.id.clone(),
        },
    );
    write_gate(
        &cfg,
        "T-A",
        vec![report(
            "e1",
            vec![cov_result(
                "coverage",
                CheckStatus::Pass,
                detail(&[(5, 10)], Some(50)),
            )],
        )],
    );

    let before = listing(&cfg.factory.state_root);
    let v = project_view::project_status(&cfg).expect("the status");
    assert!(v.get("coverage").is_some(), "missing the coverage field");

    // It equals coverage::coverage on the same inputs.
    let gates = GateReader::new(&cfg.factory.state_root).list().unwrap();
    let history = inbox.history().unwrap();
    let list = ticket_view::list(&cfg).unwrap();
    let open: Vec<Value> = list
        .iter()
        .filter(|t| t["open"] == json!(true))
        .cloned()
        .collect();
    assert_eq!(
        v["coverage"],
        coverage(&gates, &history, &open, &cfg.gates.checks())
    );

    // It writes nothing.
    assert_eq!(listing(&cfg.factory.state_root), before);
}
