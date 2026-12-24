//! Flow scenario: `fabricated tickets` and `fabricated ticket <id>` print
//! the two ticket views as one JSON array / object each. Both are
//! read-only: no lock, nothing written.

mod common;

use serde_json::json;

use common::*;

const CONFIG: &str = r#"
[factory]
name = "flow-tickets"
state_root = "state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "checkout"
"#;

fn rig() -> (tempfile::TempDir, std::path::PathBuf) {
    factory(CONFIG)
}

#[test]
fn f_tickets_on_an_empty_factory_prints_an_empty_array() {
    let (_dir, cfg) = rig();
    let out = run(&cfg, &["tickets"]);
    assert_eq!(json(&out), json!([]));
}

#[test]
fn f_tickets_and_ticket_after_open_and_issue_fetched() {
    let (_dir, cfg) = rig();
    run(&cfg, &["open", "GH-7"]);
    run(
        &cfg,
        &[
            "emit",
            "issue.fetched",
            "--payload",
            r#"{"ticket":"GH-7","number":7,"title":"Fix bug"}"#,
        ],
    );

    let list = json(&run(&cfg, &["tickets"]));
    let gh7 = list
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["ticket"] == "GH-7")
        .expect("GH-7 is tracked: {list}");
    assert_eq!(gh7["issue_number"], json!(7));
    assert_eq!(gh7["github_url"], json!("https://github.com/o/n/issues/7"));

    let d = json(&run(&cfg, &["ticket", "GH-7"]));
    assert_eq!(d["ticket"], json!("GH-7"));
    assert!(
        d["events"].as_array().is_some(),
        "the detail view has an events array: {d}"
    );
}

#[test]
fn f_ticket_unknown_is_an_error() {
    let (_dir, cfg) = rig();
    let out = run_raw(&cfg, &["ticket", "NO-SUCH"]);
    assert!(!out.status.success());
}

#[test]
fn f_tickets_usage_errors() {
    let (_dir, cfg) = rig();
    for args in [&["tickets", "extra"][..], &["ticket"][..]] {
        let out = run_raw(&cfg, args);
        assert!(!out.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("usage: fabricated"),
            "stderr for {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// GH-23: a Plant Manager decision that has no route is still rejected to
/// `inbox/rejected/` with its reason and no job is queued (routing is
/// unchanged), but the ticket view counts it as one of the ticket's events,
/// in emit order, so `status`, `stage`, `last_event` and the detail
/// `events` follow the decision.
#[cfg(unix)]
#[test]
fn f_an_unrouted_pm_decision_attaches_to_the_ticket() {
    let (dir, cfg) = rig();
    init_repo(dir.path());

    // Open the ticket and drain right away, so `ticket.opened` is handled
    // and the `ticket.worktree.ready` it emits is archived before the
    // decision exists.
    run(&cfg, &["open", "GH-7"]);
    run(&cfg, &["drain"]);

    // An unrouted kind that names the ticket, then the unrouted decision:
    // the decision is the last event naming the ticket in emit order.
    let other = json(&run(
        &cfg,
        &["emit", "issue.opened", "--payload", r#"{"ticket":"GH-7"}"#],
    ))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let decision = json(&run(
        &cfg,
        &[
            "emit",
            "pm.approved",
            "--payload",
            r#"{"ticket":"GH-7","by":"tom"}"#,
        ],
    ))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let drained = run(&cfg, &["drain"]);

    // Routing is unchanged: both are rejected to `state/inbox/rejected/`
    // with their reason, and no `job.queued` was emitted for the decision.
    for id in [&other, &decision] {
        assert!(
            dir.path()
                .join(format!("state/inbox/rejected/event-{id}.json"))
                .exists(),
            "event {id} is rejected: {drained}"
        );
        assert!(
            dir.path()
                .join(format!("state/inbox/rejected/event-{id}.reason.txt"))
                .exists(),
            "event {id} has a reason: {drained}"
        );
    }
    for sub in ["events", "processed"] {
        let inbox = dir.path().join(format!("state/inbox/{sub}"));
        for entry in std::fs::read_dir(&inbox).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let ev: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert!(
                !(ev["kind"] == "job.queued"
                    && ev["payload"]["event_id"].as_str() == Some(decision.as_str())),
                "no job.queued for the decision: {ev}"
            );
        }
    }

    // The ticket view counts the rejected decision as one of the ticket's
    // events, in emit order: `status`, `stage` and `last_event` follow it,
    // and the detail `events` include it. The other rejected kind stays out.
    let list = json(&run(&cfg, &["tickets"]));
    let gh7 = list
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["ticket"] == "GH-7")
        .unwrap_or_else(|| panic!("GH-7 is tracked: {list}"));
    assert_eq!(gh7["status"], json!("pm.approved"));
    assert_eq!(gh7["stage"], json!("pm"));
    assert_eq!(gh7["last_event"]["id"].as_str(), Some(decision.as_str()));
    assert_eq!(gh7["last_event"]["kind"], json!("pm.approved"));

    let d = json(&run(&cfg, &["ticket", "GH-7"]));
    assert_eq!(d["status"], json!("pm.approved"));
    assert_eq!(d["stage"], json!("pm"));
    assert_eq!(d["last_event"]["id"].as_str(), Some(decision.as_str()));
    let kinds: Vec<&str> = d["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert!(
        kinds.contains(&"pm.approved"),
        "the decision is in the events: {kinds:?}"
    );
    assert!(
        !kinds.contains(&"issue.opened"),
        "the other rejected kind stays out: {kinds:?}"
    );
    assert_eq!(
        kinds.last().copied(),
        Some("pm.approved"),
        "the decision is the last event: {kinds:?}"
    );
}
