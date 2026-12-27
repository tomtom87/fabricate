//! Acceptance tests for the QA request path (specs/qa-request.md, GH-79):
//! `qa::submit` validates the request, allocates a `qa-NNNNNN` id, writes
//! the queued record, and wakes the factory with exactly one inbox event.

use fabricate_core::config::Config;
use fabricate_core::dispatcher::Dispatcher;
use fabricate_core::inbox::Inbox;
use fabricate_core::qa::{submit, QaMode, QaRecord, QaRequest, QaState};
use fabricate_core::worker::{self, WorkReport};
use serde_json::json;

/// A valid branch request in `Land` mode: `submit` allocates a
/// `qa-NNNNNN` id, writes the queued record to
/// `<state_root>/state/qa/<request_id>.json`, and emits exactly one
/// `land.requested` wake event carrying the request.
#[test]
fn valid_branch_request_writes_queued_record_and_emits_land_requested() {
    let dir = tempfile::tempdir().unwrap();
    let state_root = dir.path().join("state");

    let request = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("fabricate/GH-79".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned(), "impact".to_owned()],
        targets: vec!["linux-x86_64".to_owned()],
        project: "demo".to_owned(),
    };

    let request_id = submit(&state_root, &request).unwrap();

    // The id is a `qa-NNNNNN` and the record lives at the contract path.
    let digits = request_id
        .strip_prefix("qa-")
        .unwrap_or_else(|| panic!("request id `{request_id}` does not start with `qa-`"));
    assert_eq!(
        digits.len(),
        6,
        "request id `{request_id}` is not `qa-NNNNNN`"
    );
    assert!(
        digits.bytes().all(|b| b.is_ascii_digit()),
        "request id `{request_id}` is not `qa-NNNNNN`"
    );

    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{request_id}.json"));
    assert!(record_path.is_file(), "{} missing", record_path.display());

    // The record holds the normalized request in the queued state.
    let text = std::fs::read_to_string(&record_path).unwrap();
    let record: QaRecord = serde_json::from_str(&text).unwrap();
    assert_eq!(record.request_id, request_id);
    assert_eq!(record.state, QaState::Queued);
    assert_eq!(record.request, request);

    // Exactly one wake event: `land.requested`, carrying the request.
    let events = Inbox::attach(&state_root).history().unwrap();
    assert_eq!(
        events.len(),
        1,
        "expected exactly one inbox event, got {events:?}"
    );
    let event = &events[0];
    assert_eq!(event.kind, "land.requested");
    assert_eq!(event.payload["request_id"], request_id);
    assert_eq!(event.payload["mode"], "land");
    assert_eq!(event.payload["ref"], "fabricate/GH-79");
    assert_eq!(event.payload["jobs"], json!(["ci", "impact"]));
    assert_eq!(event.payload["targets"], json!(["linux-x86_64"]));
    assert_eq!(event.payload["project"], "demo");
}

/// `Check` mode emits `qa.requested`, and empty `jobs` normalize to
/// `["ci"]` in both the record and the event payload.
#[test]
fn check_mode_emits_qa_requested_and_defaults_jobs_to_ci() {
    let dir = tempfile::tempdir().unwrap();
    let state_root = dir.path().join("state");

    let request = QaRequest {
        mode: QaMode::Check,
        r#ref: Some("main".to_owned()),
        patch: None,
        jobs: vec![],
        targets: vec![],
        project: "demo".to_owned(),
    };

    let request_id = submit(&state_root, &request).unwrap();

    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{request_id}.json"));
    let text = std::fs::read_to_string(&record_path).unwrap();
    let record: QaRecord = serde_json::from_str(&text).unwrap();
    assert_eq!(record.state, QaState::Queued);
    assert_eq!(record.request.jobs, vec!["ci".to_owned()]);

    let events = Inbox::attach(&state_root).history().unwrap();
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event.kind, "qa.requested");
    assert_eq!(event.payload["request_id"], request_id);
    assert_eq!(event.payload["mode"], "check");
    assert_eq!(event.payload["ref"], "main");
    assert_eq!(event.payload["jobs"], json!(["ci"]));
}

/// Without a non-blank `ref` or `patch`, `submit` rejects the request and
/// leaves no record and no inbox event behind.
#[test]
fn missing_ref_and_patch_is_rejected_without_side_effects() {
    let dir = tempfile::tempdir().unwrap();
    let state_root = dir.path().join("state");

    let request = QaRequest {
        mode: QaMode::Land,
        r#ref: None,
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "demo".to_owned(),
    };
    assert!(submit(&state_root, &request).is_err());

    let blank = QaRequest {
        r#ref: Some("   ".to_owned()),
        patch: Some(String::new()),
        ..request
    };
    assert!(submit(&state_root, &blank).is_err());

    assert!(!state_root.join("state").join("qa").exists());
    assert!(Inbox::attach(&state_root).history().unwrap().is_empty());
}

/// A `ref` with whitespace, a leading `-`, or a NUL is rejected, as is an
/// unknown job; none of them writes a record or emits an event.
#[test]
fn invalid_ref_and_unknown_job_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let state_root = dir.path().join("state");

    let base = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("main".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "demo".to_owned(),
    };

    let spaced = QaRequest {
        r#ref: Some("has space".to_owned()),
        ..base.clone()
    };
    assert!(submit(&state_root, &spaced).is_err());

    let dashed = QaRequest {
        r#ref: Some("-rf".to_owned()),
        ..base.clone()
    };
    assert!(submit(&state_root, &dashed).is_err());

    let nulled = QaRequest {
        r#ref: Some("bad\0ref".to_owned()),
        ..base.clone()
    };
    assert!(submit(&state_root, &nulled).is_err());

    let unknown_job = QaRequest {
        jobs: vec!["ci".to_owned(), "nope".to_owned()],
        ..base.clone()
    };
    assert!(submit(&state_root, &unknown_job).is_err());

    assert!(!state_root.join("state").join("qa").exists());
    assert!(Inbox::attach(&state_root).history().unwrap().is_empty());
}

/// Back-to-back submissions get distinct `qa-NNNNNN` ids, one per record
/// on disk, each with its own wake event.
#[test]
fn sequential_submissions_allocate_distinct_request_ids() {
    let dir = tempfile::tempdir().unwrap();
    let state_root = dir.path().join("state");

    let mut ids = Vec::new();
    for i in 0..3u32 {
        let request = QaRequest {
            mode: QaMode::Check,
            r#ref: Some(format!("branch-{i}")),
            patch: None,
            jobs: vec!["ci".to_owned()],
            targets: vec![],
            project: "demo".to_owned(),
        };
        ids.push(submit(&state_root, &request).unwrap());
    }

    let unique: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(unique.len(), ids.len(), "ids were not distinct: {ids:?}");
    for id in &ids {
        let record_path = state_root
            .join("state")
            .join("qa")
            .join(format!("{id}.json"));
        assert!(record_path.is_file(), "{} missing", record_path.display());
    }
    assert_eq!(Inbox::attach(&state_root).history().unwrap().len(), 3);
}

/// The qa scheduler (specs/qa-scheduler.md, GH-91): when background-class
/// runs hold every non-reserved slot, a `Land` request still lands on the
/// reserved slot and is not held behind the background runs.
#[test]
fn land_runs_on_the_reserved_slot_when_background_holds_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let state_root = dir.path().join("state");
    let toml = format!(
        r#"
[factory]
name = "qa-scheduler"
state_root = "{root}/state"

[qa]
enabled = true
slots = 3
background = ["fuzz"]
reserve_land_slots = 1

[[lanes]]
name = "qa"
slots = 3
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"

[[routes]]
kind = "qa.requested"
lane = "qa"
"#,
        root = dir.path().display(),
    );
    let cfg = Config::from_toml_str(&toml).unwrap();
    let disp = Dispatcher::open(&cfg).unwrap();

    // Schedule background-class runs until every non-reserved slot is held:
    // two `Check` requests whose jobs are all in `[qa] background` take the
    // two non-reserved slots (0 and 1).
    for i in 0..2 {
        let request = QaRequest {
            mode: QaMode::Check,
            r#ref: Some(format!("bg-{i}")),
            patch: None,
            jobs: vec!["fuzz".to_owned()],
            targets: vec![],
            project: "qa-scheduler".to_owned(),
        };
        submit(&state_root, &request).unwrap();
    }
    settle(&cfg, &disp);

    // Submit a `Land` request: every non-reserved slot is held, so it must
    // land on the reserved slot (2), not be held behind the background runs.
    let request = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("land-1".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "qa-scheduler".to_owned(),
    };
    let land_request_id = submit(&state_root, &request).unwrap();
    let reports = settle(&cfg, &disp);

    let land = reports
        .iter()
        .find(|r| r.result == "land.queued")
        .unwrap_or_else(|| panic!("no `land.queued` announcement: {reports:?}"));
    assert_eq!(land.detail["request_id"], json!(land_request_id));
    // The land run is running on the reserved slot, not held.
    let slot = land.detail.get("slot").and_then(|v| v.as_u64());
    assert_eq!(
        slot,
        Some(2),
        "the land run should hold the reserved slot (2), got {slot:?}: {}",
        serde_json::to_string_pretty(&land.detail).unwrap()
    );
}

/// Drain the dispatcher and the `qa` worker until no more work is done,
/// returning the workers' reports in order.
fn settle(cfg: &Config, disp: &Dispatcher) -> Vec<WorkReport> {
    let mut reports = Vec::new();
    loop {
        disp.drain().unwrap();
        let ran = worker::drain(cfg, "qa").unwrap();
        let n = ran.len();
        reports.extend(ran);
        if n == 0 {
            return reports;
        }
    }
}
